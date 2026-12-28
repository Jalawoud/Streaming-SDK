//! First-party desktop output and checked streams. See sound.md.
use crate::{audio, common::*};
use host::{
    audio::{AudioPacket, AudioStream},
    lifecycle::{CleanupResult, ProviderScope},
    logging::Logger,
    outcome::{Completion, Decision},
};
use serde::Deserialize;
use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};
use streaming_host_audio::CheckedAudioStream;

#[cfg(any(target_os = "linux", windows, target_os = "macos"))]
mod desktop;
#[cfg(test)]
mod tests;

type Opening = Completion<io::Result<Box<dyn AudioStream>>>;

// CheckedAudioStream consumes its source and exposes just the packet result.
// Keep its decision and the cleanup hook accessible to the owning endpoint.
struct Source {
    stream: Box<dyn AudioStream>,
    decision: Decision,
}
struct Observed(Arc<Mutex<Source>>);
impl AudioStream for Observed {
    fn next_packet(
        &mut self,
        timeout: Duration,
        decision: &mut Decision,
    ) -> io::Result<Option<AudioPacket>> {
        let mut source = self.0.lock().unwrap();
        let result = source.stream.next_packet(timeout, decision);
        source.decision = decision.clone();
        result
    }
}

struct Capture {
    checked: CheckedAudioStream,
    source: Arc<Mutex<Source>>,
    scope: ProviderScope,
}
impl Capture {
    fn new(stream: Box<dyn AudioStream>, scope: ProviderScope) -> Self {
        let source = Arc::new(Mutex::new(Source {
            stream,
            decision: Decision::default(),
        }));
        scope.started();
        Self {
            checked: CheckedAudioStream::new(
                Box::new(Observed(source.clone())),
                scope.context().logger().clone(),
            ),
            source,
            scope,
        }
    }

    fn packet(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        let nanos = u64::from_le_bytes(
            input
                .try_into()
                .map_err(|_| Error::invalid("expected u64 timeout in ns"))?,
        );
        let packet = self.checked.next_packet(Duration::from_nanos(nanos));
        let source = self.source.lock().unwrap();
        if packet
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::InvalidData)
            && source.decision == Decision::default()
        {
            return Err(Error::failed("invalid audio callback reply"));
        }
        // The checked stream already diagnosed logical violations. Do not
        // promote missing explanations to success or forward unsafe log text.
        let decision = if source.decision.validate().is_ok() {
            source.decision.clone()
        } else {
            Decision::default()
        };
        audio::encode_observed(&packet, Some(&decision))
    }

    fn cleanup(self) -> CleanupResult {
        self.scope.stop_handle().cancel();
        self.source
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stream
            .cleanup()
    }
}

enum Active {
    Capture(Capture),
    #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
    Effect(streaming_host_audio::AudioProcessing),
}
struct Sound {
    peer: Peer,
    logger: Logger,
    active: Option<Active>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Config {}
    let _: Config = parse(config)?;
    let peer = peer.ok_or_else(|| Error::invalid("sound requires a trusted host callback"))?;
    let sink = peer.clone();
    let logger = Logger::with_diagnostics(move |event| {
        sink.invoke("sound.diagnostic", &serde_json::to_vec(event)?)
            .map(|_| ())
            .map_err(|_| io::Error::other("sound diagnostic delivery failed"))
    });
    Ok(Box::new(Sound {
        peer,
        logger,
        active: None,
    }))
}

impl Sound {
    fn begin(&mut self, opened: Opening, scope: ProviderScope) -> Result<Vec<u8>> {
        opened
            .decision
            .check_result(opened.result.is_ok())
            .map_err(Error::failed)?;
        let status = opened.result.map(|stream| {
            self.active = Some(Active::Capture(Capture::new(stream, scope)));
            None
        });
        audio::encode_observed(&status, Some(&opened.decision))
    }

    fn retire(&mut self) -> CleanupResult {
        if let Some(Active::Capture(stream)) = self.active.take() {
            stream.cleanup()?;
        }
        Ok(())
    }
}
impl Drop for Sound {
    fn drop(&mut self) {
        if let Err(failure) = self.retire() {
            failure.warn(
                &self.logger,
                "Audio cleanup unconfirmed",
                "Stream teardown continues",
            );
        }
    }
}

impl Endpoint for Sound {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "checked.open" | "desktop.open" | "processing.open" if self.active.is_some() => {
                Err(Error::invalid("retire the active sound stream first"))
            }
            "checked.open" => {
                if !input.is_empty() {
                    return Err(Error::invalid("checked.open takes no input"));
                }
                let scope = ProviderScope::new(self.logger.clone());
                let opened =
                    Completion::run(|d| audio::open_stream(&self.peer, d, audio::decode_observed));
                self.begin(opened, scope)
            }
            #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
            "desktop.open" => {
                let scope = ProviderScope::new(self.logger.clone());
                let opened = desktop::start(&self.peer, &scope.context(), input)?;
                self.begin(opened, scope)
            }
            #[cfg(windows)]
            "desktop.inspect" => desktop::inspect(&self.peer, input),
            "next_packet" => match self.active.as_mut() {
                Some(Active::Capture(stream)) => stream.packet(input),
                _ => Err(Error::invalid("no open sound stream")),
            },
            #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
            "processing.open" => {
                self.active = Some(Active::Effect(desktop::effect(
                    &self.peer,
                    &self.logger,
                    parse(input)?,
                    Default::default(),
                )?));
                Ok(vec![])
            }
            #[cfg(any(target_os = "linux", windows, target_os = "macos"))]
            "processing.apply" => match self.active.as_mut() {
                Some(Active::Effect(effect)) => desktop::apply(effect, input),
                _ => Err(Error::invalid("no open audio effect")),
            },
            "cleanup" => {
                if !input.is_empty() || self.active.is_none() {
                    return Err(Error::invalid(
                        "cleanup requires an active stream and no input",
                    ));
                }
                match self.retire() {
                    Ok(()) => Ok(vec![]),
                    Err(e) => {
                        json(serde_json::json!({"reason":e.reason(),"audit_id":e.audit_id()}))
                    }
                }
            }
            _ => Err(Error::unsupported()),
        }
    }
}
