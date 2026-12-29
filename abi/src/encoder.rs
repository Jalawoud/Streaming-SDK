//! Encoder provider and single-session owner for the versioned streaming ABI.
use crate::common::*;
use host::{
    encoder::*,
    lifecycle::{ProviderScope, ResourceReuse},
    logging::{FailureAction, Logger},
    outcome::{Completion, Decision},
    participation::Region,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) mod foreign;
#[cfg(target_os = "linux")]
mod isolated;
pub(crate) mod media;
mod native;
mod report;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    provider: Option<String>,
    #[cfg(feature = "host-modules")]
    backends: Option<Vec<String>>,
    #[serde(default)]
    diagnostics: bool,
    #[serde(default)]
    regions: bool,
    reuse: Option<Reuse>,
    #[cfg(target_os = "linux")]
    channels: Option<isolated::Channels>,
}

#[derive(Deserialize, Serialize)]
enum Reuse {
    Independent,
    Shared(String),
    AfterRelease(String),
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Route {
    candidate: String,
    config: EncoderConfig,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Defaults {
    codec: Codec,
    width: u32,
    height: u32,
    frame_rate: FrameRate,
    bitrate_bps: u64,
    input: FrameKind,
}

fn bad_reply() -> EncoderError {
    EncoderError::new(
        EncoderErrorKind::Failed,
        "The encoder returned an invalid reply",
    )
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let options: Options = parse(config)?;
    #[cfg(feature = "host-modules")]
    if options.backends.is_some() && options.provider.as_deref() != Some("ffmpeg") {
        return Err(Error::invalid("Only FFmpeg accepts backend filters"));
    }
    if options.regions
        && (peer.is_none() || !matches!(options.provider.as_deref(), None | Some("callback")))
    {
        return Err(Error::invalid(
            "Region callback opt-in requires a callback provider",
        ));
    }
    let log = if options.diagnostics {
        Some(report::logger(
            peer.as_ref()
                .ok_or_else(|| Error::invalid("Diagnostic peer required"))?,
        ))
    } else {
        None
    };
    #[cfg(target_os = "linux")]
    if let Some(channels) = options.channels {
        if options.provider.as_deref() != Some("worker")
            || (peer.is_some() && log.is_none())
            || options.reuse.is_some()
        {
            return Err(Error::invalid(
                "Worker channels require a dedicated worker endpoint",
            ));
        }
        return isolated::attach(channels, log);
    }
    let provider: Option<Box<dyn Installed>> =
        match (options.provider.as_deref(), peer, options.reuse) {
            (Some("callback") | None, Some(peer), reuse) => {
                let reuse = match reuse {
                    Some(Reuse::Shared(key)) if valid_backend_id(&key) => {
                        ResourceReuse::Shared(key)
                    }
                    Some(Reuse::AfterRelease(key)) if valid_backend_id(&key) => {
                        ResourceReuse::AfterRelease(key)
                    }
                    None | Some(Reuse::Independent) => ResourceReuse::Independent,
                    _ => return Err(Error::invalid("Invalid encoder resource key")),
                };
                Some(Box::new(foreign::Provider {
                    peer,
                    reuse,
                    regions: options.regions,
                }))
            }
            #[cfg(feature = "host-modules")]
            (Some(name), peer, None) => Some(crate::codecs::provider(
                name,
                options.backends.as_deref(),
                peer.as_ref(),
                log.is_some(),
            )?),
            #[cfg(all(feature = "streaming-host-encode", not(feature = "host-modules")))]
            (Some("ffmpeg"), peer, None) if peer.is_none() || log.is_some() => {
                Some(Box::new(streaming_host_encode::FfmpegProvider::default()))
            }
            #[cfg(not(feature = "streaming-host-encode"))]
            (Some("ffmpeg"), peer, None) if peer.is_none() || log.is_some() => {
                return Err(Error::unsupported());
            }
            (None, None, None) => None,
            _ => {
                return Err(Error::invalid(
                    "Invalid encoder provider, peer or reuse configuration",
                ));
            }
        };
    Ok(Box::new(Encoder {
        provider,
        supplied: None,
        active: None,
        pins: Default::default(),
        logger: log.unwrap_or_else(|| Logger::stderr("streaming-abi.encoder")),
    }))
}

pub(crate) trait Publish {
    #[cfg(any(target_os = "linux", windows))]
    fn publish(self: Box<Self>) -> std::io::Result<()>;
}

impl<T: EncoderProvider> Publish for T {
    #[cfg(any(target_os = "linux", windows))]
    fn publish(self: Box<Self>) -> std::io::Result<()> {
        worker::publish(*self)
    }
}

pub(crate) trait Installed: EncoderProvider + Publish {
    /// Only an explicitly selected built-in converter may accept a different
    /// capture size. The provider still validates its actual import and layout.
    fn scales(&self, _config: &EncoderConfig, _capture: (u32, u32)) -> bool {
        false
    }
}

impl Installed for foreign::Provider {}
#[cfg(all(feature = "streaming-host-encode", not(feature = "host-modules")))]
impl Installed for streaming_host_encode::FfmpegProvider {}

/// Share the scoped provider with the broker, without allowing a second
/// independent worker publication of a host-authorized provider.
#[cfg(all(feature = "host-managers", any(target_os = "linux", windows)))]
pub(crate) fn attach_provider(
    provider: std::sync::Arc<dyn EncoderProvider>,
    logger: Logger,
) -> Box<dyn Endpoint> {
    Box::new(Encoder {
        provider: None,
        supplied: Some(provider),
        active: None,
        pins: Default::default(),
        logger,
    })
}

struct Encoder {
    provider: Option<Box<dyn Installed>>,
    supplied: Option<std::sync::Arc<dyn EncoderProvider>>,
    active: Option<Active>,
    pins: native::Pins,
    logger: Logger,
}

struct Active {
    session: Box<dyn EncoderSession>,
    scope: ProviderScope,
    readiness: OutputReadiness,
    config: EncoderConfig,
    pending: BTreeMap<u64, u64>,
    draining: bool,
    complete: bool,
    failed: bool,
}

impl Drop for Active {
    fn drop(&mut self) {
        // Session is declared before scope so even its destructor runs
        // while the provider still owns its reserved resources.
        self.scope.finish_with(|| self.session.cleanup());
    }
}

impl Active {
    fn submit(
        &mut self,
        frame: EncoderFrame,
        regions: &[Region],
        logger: &Logger,
        provider: Option<&dyn Installed>,
    ) -> Result<Vec<u8>> {
        if self.draining {
            return Err(Error::invalid("Encoder intake is closed"));
        }
        let sequence = frame.sequence();
        let timestamp = frame.timestamp_ns();
        if frame.kind() != self.config.input
            || (frame.dimensions() != (self.config.width, self.config.height)
                && !provider.is_some_and(|p| p.scales(&self.config, frame.dimensions())))
        {
            return Err(Error::invalid("Frame differs from the opened input route"));
        }
        if self.pending.contains_key(&sequence) {
            return Err(Error::invalid("Duplicate in-flight sequence"));
        }
        if self.pending.len() >= 256 {
            return Err(Error::invalid("Poll before submitting more frames"));
        }
        let mut decision = Decision::default();
        self.session.set_regions(sequence, regions);
        let result = self.session.submit_reported(frame, &mut decision);
        if let Err(reason) = decision.check_result(result.is_ok()) {
            // An ambiguous acceptance cannot safely be retried on this instance.
            self.failed = true;
            let error = result
                .err()
                .unwrap_or_else(|| EncoderError::new(EncoderErrorKind::Failed, reason));
            let mut warning = error.warning(
                "encoder.submit",
                FailureAction::FailOperation,
                "Encoder submission violated its outcome contract",
                "Retire this encoder before submitting more frames.",
            );
            warning.audit_id = warning
                .audit_id
                .or_else(|| decision.explanation().and_then(|w| w.audit_id));
            let decision = Decision::explained(logger, warning);
            return json(Completion {
                result: EncoderResult::<bool>::Err(error),
                decision,
            });
        }
        let result = result.map(|status| match status {
            SubmitResult::Accepted => {
                self.pending.insert(sequence, timestamp);
                true
            }
            SubmitResult::Busy(_) => false,
        });
        json(Completion { result, decision })
    }

    fn output(&mut self, drain: bool) -> Result<Vec<u8>> {
        let result = if drain {
            self.draining = true;
            if self.complete {
                Ok(DrainResult::Complete)
            } else {
                self.session.drain()
            }
        } else {
            if self.draining {
                return Err(Error::invalid("Continue draining the encoder"));
            }
            self.session
                .poll()
                .map(|unit| unit.map_or(DrainResult::Pending, DrainResult::Output))
        };
        let result = result.and_then(|state| {
            match &state {
                DrainResult::Complete if !self.pending.is_empty() => return Err(bad_reply()),
                DrainResult::Complete => self.complete = true,
                DrainResult::Output(unit) => {
                    if unit.bytes.is_empty()
                        || self.pending.get(&unit.sequence) != Some(&unit.timestamp_ns)
                        || unit
                            .pyrowave
                            .is_some_and(|p| p.critical_bytes > unit.bytes.len())
                    {
                        return Err(bad_reply());
                    }
                    self.pending.remove(&unit.sequence);
                }
                DrainResult::Pending => {}
            }
            Ok(state)
        });
        self.failed = result.is_err();
        media::encode_output(result)
    }
}

impl Encoder {
    fn provider(&self) -> Result<&dyn EncoderProvider> {
        if self.active.is_some() {
            return Err(Error::invalid("Clean up the encoder first"));
        }
        self.provider
            .as_deref()
            .map(|p| p as &dyn EncoderProvider)
            .or(self.supplied.as_deref())
            .ok_or_else(|| Error::invalid("No encoder provider selected"))
    }

    fn route(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let Route { candidate, config } = parse(input)?;
        if !valid_backend_id(&candidate) {
            return Err(Error::invalid("Invalid encoder candidate"));
        }
        config.validate().map_err(Error::invalid)?;
        let provider = self.provider()?;
        let reuse = provider.resource_reuse(&candidate, &config);
        if method == "resource_reuse" {
            return json(match reuse {
                ResourceReuse::Independent => Reuse::Independent,
                ResourceReuse::Shared(key) => Reuse::Shared(key),
                ResourceReuse::AfterRelease(key) => Reuse::AfterRelease(key),
            });
        }
        let scope = ProviderScope::new(self.logger.clone());
        let context = scope.context();
        if let Err(error) = context.reserve(reuse) {
            return json(EncoderResult::<()>::Err(error.into()));
        }
        if method == "probe" {
            return json(provider.probe(&candidate, &config, &context));
        }
        let session = match provider.open(&candidate, &config, &context) {
            Ok(session) => session,
            Err(error) => return json(EncoderResult::<()>::Err(error)),
        };
        scope.started();
        self.active = Some(Active {
            session,
            scope,
            readiness: OutputReadiness::new(self.logger.clone()),
            config,
            pending: BTreeMap::new(),
            draining: false,
            complete: false,
            failed: false,
        });
        json(EncoderResult::Ok(()))
    }
}

impl Endpoint for Encoder {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "valid_backend_id" => json(valid_backend_id(&parse::<String>(input)?)),
            "valid_preference" => json(valid_preference(&parse::<String>(input)?)),
            "config" => {
                let d: Defaults = parse(input)?;
                json(EncoderConfig::new(
                    d.codec,
                    d.width,
                    d.height,
                    d.frame_rate,
                    d.bitrate_bps,
                    d.input,
                ))
            }
            "validate" => json(parse::<EncoderConfig>(input)?.validate()),
            "rtx_hdr" => json(RtxHdrSettings::from_tuning(&parse(input)?)),
            "write_tuning" => {
                let (settings, mut tuning): (RtxHdrSettings, BTreeMap<String, TuningValue>) =
                    parse(input)?;
                settings.write_tuning(&mut tuning).map_err(Error::invalid)?;
                json(tuning)
            }
            "validated_error" => report::error(input),
            "warning" => report::warning(input, None),
            "warn" => report::warning(input, Some(&self.logger)),
            "check_control_reply" => {
                let Completion {
                    result,
                    mut decision,
                }: Completion<EncoderResult<ControlResult>> = parse(input)?;
                let result = check_control_reply(
                    result.map_err(EncoderError::validated),
                    &mut decision,
                    &self.logger,
                );
                json(Completion { result, decision })
            }
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            "drm_pq" => {
                json(HdrMetadata::from_drm_pq(input.try_into().map_err(
                    |_| Error::invalid("Expected 32 DRM metadata bytes"),
                )?))
            }
            #[cfg(any(target_os = "linux", windows))]
            "worker_descriptor" => {
                let descriptor = parse(input)?;
                worker::validate_descriptor(&descriptor).map_err(Error::invalid)?;
                json(worker::supports_startup_handoff(&descriptor))
            }
            #[cfg(any(target_os = "linux", windows))]
            "worker_validate_frame" => {
                let (frame, _) = media::decode_submission(input)?;
                json(worker::Client::validate_frame(&frame))
            }
            #[cfg(any(target_os = "linux", windows))]
            "worker_publish" => {
                self.provider()?;
                let provider = self.provider.take().ok_or_else(Error::unsupported)?;
                provider.publish()?;
                json(())
            }
            "plane_bytes" => {
                let (&index, packet) = input
                    .split_first()
                    .ok_or_else(|| Error::invalid("Missing plane index"))?;
                let EncoderFrame::Cpu(frame) = media::decode_frame(packet)? else {
                    return Err(Error::unsupported());
                };
                frame
                    .plane_bytes(index as usize)
                    .map(<[u8]>::to_vec)
                    .ok_or_else(|| Error::invalid("Invalid CPU plane index"))
            }
            "mastering_metadata" => {
                let settings: RtxHdrSettings = parse(input)?;
                settings.validate().map_err(Error::invalid)?;
                json(settings.mastering_metadata())
            }
            "validate_frame" => {
                let (frame, _) = media::decode_submission(input)?;
                json((
                    frame.kind(),
                    frame.dimensions(),
                    frame.sequence(),
                    frame.timestamp_ns(),
                    frame.color(),
                ))
            }
            "retain" | "retain_cv_pixel_buffer" => {
                self.pins.retain(input, method == "retain_cv_pixel_buffer")
            }
            "release" => self.pins.release(parse(input)?),
            "enumerate" => json(self.provider()?.enumerate()),
            "resource_reuse" | "probe" | "open" => self.route(method, input),
            "cleanup" => {
                drop(self.active.take());
                json(())
            }
            "submit" | "submit_retained" | "poll" | "control" | "output_due" | "readiness"
            | "drain" => {
                let active = self
                    .active
                    .as_mut()
                    .ok_or_else(|| Error::invalid("Open an encoder first"))?;
                if active.failed {
                    return Err(Error::invalid("Retire the failed encoder first"));
                }
                match method {
                    "submit" | "submit_retained" => {
                        let (frame, regions) = if method == "submit" {
                            media::decode_submission(input)?
                        } else {
                            (self.pins.copy(parse(input)?)?, Vec::new())
                        };
                        active.submit(frame, &regions, &self.logger, self.provider.as_deref())
                    }
                    "readiness" => json(active.readiness.query(active.session.as_mut())),
                    "output_due" => json(active.session.output_due()),
                    "control" => {
                        if active.draining {
                            return Err(Error::invalid("Control after drain"));
                        }
                        let mut decision = Decision::default();
                        let control = parse(input)?;
                        if let EncoderControl::SetRtxHdr(settings) = control {
                            settings.validate().map_err(Error::invalid)?
                        }
                        let result =
                            active
                                .session
                                .control_reported(control, &self.logger, &mut decision);
                        let result = check_control_reply(result, &mut decision, &self.logger);
                        json(Completion { result, decision })
                    }
                    _ => active.output(method == "drain"),
                }
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests;
