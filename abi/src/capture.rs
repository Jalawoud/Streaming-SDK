//! SDK adapters for trusted input and video providers. Each instance runs on its owner thread.
use crate::common::*;
use host::{
    encoder::EncoderFrame,
    frame_limiter::{AutomaticPolicy, FrameLimiter, FrameRate, LaunchPlan},
    lifecycle::{CleanupFailure, CleanupResult},
    logging::{FailureAction, Warning},
    outcome::Decision,
    stream::{
        BlackFrames, CaptureProvider, GamepadFeedback, InputEvent, InputProvider, ProviderResult,
        VideoProvider,
    },
};
use serde::Deserialize;
use std::collections::BTreeMap;

mod android;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod gamma;
mod layers;
mod limiter;
mod native;
#[cfg(target_os = "linux")]
pub(crate) mod processor;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct Options {
    hooks: layers::Config,
    limiter_keys: Vec<String>,
    deadzone: u16,
    invert_left_y: bool,
    invert_right_y: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Feedback {
    events: Vec<GamepadFeedback>,
    rumble_percent: u8,
    haptics_percent: u8,
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct Policy {
    enabled: bool,
    configured: Option<u32>,
    virtual_display_active: bool,
    auto_virtual_frame_generation: bool,
    frame_generation_active: bool,
    lossless_scaling_limit: Option<u32>,
    client_display_rate: Option<u32>,
    stream_rate: Option<u32>,
}
fn rate(value: u32) -> Result<FrameRate> {
    FrameRate::from_millihertz(value).ok_or_else(|| Error::invalid("rate outside 1..=1000000 mHz"))
}
fn resolve(input: &[u8]) -> Result<Vec<u8>> {
    let p: Policy = parse(input)?;
    let policy = AutomaticPolicy {
        virtual_display_active: p.virtual_display_active,
        auto_virtual_frame_generation: p.auto_virtual_frame_generation,
        frame_generation_active: p.frame_generation_active,
        lossless_scaling_limit: p.lossless_scaling_limit.map(rate).transpose()?,
        client_display_rate: p.client_display_rate.map(rate).transpose()?,
        stream_rate: p.stream_rate.map(rate).transpose()?,
    };
    json(
        serde_json::json!({"requested":policy.requested(p.enabled),"rate":policy.resolve_rate(p.configured.map(rate).transpose()?).map(FrameRate::millihertz)}),
    )
}

struct Provider {
    layers: layers::Layers,
    peer: Peer,
    input: bool,
    capture: bool,
    video: bool,
}
fn failure(operation: &str, decision: &mut Decision) {
    *decision = Decision::with_explanation(
        Warning::new(
            "Stream provider failed",
            "The callback failed or returned an invalid result",
            "The requested result is unavailable",
        )
        .for_operation(operation, FailureAction::FailOperation),
    )
}
fn invoke<T>(
    operation: &str,
    decision: &mut Decision,
    f: impl FnOnce() -> Result<T>,
) -> ProviderResult<T> {
    match f() {
        Ok(x) => decision.fulfill(Ok(x)),
        Err(e) => {
            failure(operation, decision);
            Err(e.message.into())
        }
    }
}
impl Provider {
    fn release(&self, method: &str) -> CleanupResult {
        self.peer
            .invoke(method, &[])
            .map(|_| ())
            .map_err(|_| CleanupFailure::new(format!("{method} callback failed")))
    }
    fn close(&mut self) -> Result<Vec<u8>> {
        let mut failed = Vec::new();
        if self.video && VideoProvider::cleanup(self).is_err() {
            failed.push("video")
        }
        if self.capture && CaptureProvider::cleanup(self).is_err() {
            failed.push("capture")
        }
        if self.input && InputProvider::cleanup(self).is_err() {
            failed.push("input")
        }
        if failed.is_empty() {
            Ok(vec![])
        } else {
            Err(Error::failed(format!(
                "cleanup failed for {}",
                failed.join(", ")
            )))
        }
    }
}
impl Drop for Provider {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

impl InputProvider for Provider {
    fn apply(&mut self, event: InputEvent, d: &mut Decision) -> ProviderResult<()> {
        self.input = true;
        self.layers
            .input
            .run(event, d, std::result::Result::is_ok, |event, d| {
                invoke("input.apply", d, || {
                    self.peer.invoke("input.apply", &json(event)?).map(|_| ())
                })
            })
    }
    fn poll_feedback(&mut self, d: &mut Decision) -> ProviderResult<Vec<GamepadFeedback>> {
        self.input = true;
        self.layers.feedback.run(
            (),
            d,
            |r| r.as_ref().ok().map(Vec::is_empty),
            |(), d| {
                invoke("input.feedback", d, || {
                    let events: Vec<GamepadFeedback> =
                        parse(&self.peer.invoke("input.feedback", &[])?)?;
                    validate_feedback(&events)?;
                    Ok(events)
                })
            },
        )
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.input = false;
        self.release("input.cleanup")
    }
}
fn validate_feedback(events: &[GamepadFeedback]) -> Result<()> {
    if events.iter().any(|e| e.pad >= 16) {
        return Err(Error::invalid("invalid controller slot"));
    }
    Ok(())
}
fn packet(bytes: Vec<u8>) -> Option<Vec<u8>> {
    (!bytes.is_empty()).then_some(bytes)
}
impl CaptureProvider for Provider {
    type Frame = Vec<u8>;
    fn capture(&mut self, d: &mut Decision) -> ProviderResult<Option<Vec<u8>>> {
        self.capture = true;
        self.layers
            .capture
            .run((), d, host::stream::frame_observation, |(), d| {
                invoke("capture.frame", d, || {
                    self.peer.invoke("capture.frame", &[]).map(packet)
                })
            })
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.capture = false;
        self.release("capture.cleanup")
    }
}
impl VideoProvider<Vec<u8>> for Provider {
    type Output = Vec<u8>;
    fn encode(&mut self, frame: Vec<u8>, d: &mut Decision) -> ProviderResult<Option<Vec<u8>>> {
        self.video = true;
        self.layers
            .video
            .run(frame, d, host::stream::frame_observation, |frame, d| {
                invoke("video.encode", d, || {
                    self.peer.invoke("video.encode", &frame).map(packet)
                })
            })
    }
    fn cleanup(&mut self) -> CleanupResult {
        self.video = false;
        self.release("video.cleanup")
    }
}
fn checked<T>(operation: &str, call: impl FnOnce(&mut Decision) -> ProviderResult<T>) -> Result<T> {
    let mut d = Decision::default();
    let output = call(&mut d);
    d.check_result(output.is_ok())
        .map_err(|cause| Error::failed(format!("{operation}: unconfirmed outcome ({cause})")))?;
    output.map_err(Error::failed)
}
struct Stream {
    options: Options,
    provider: Option<Provider>,
    black: Option<BlackFrames>,
    projection: Option<android::Projection>,
    #[cfg(target_os = "linux")]
    processor: Option<processor::Channel>,
}
impl Stream {
    fn parse_event(input: &[u8]) -> Result<InputEvent> {
        let event: InputEvent = parse(input).map_err(|_| Error::invalid("invalid input event"))?;
        if event.controller_slot().is_some_and(|pad| pad >= 16)
            || matches!(
                event,
                InputEvent::GamepadBattery {
                    percent: Some(101..),
                    ..
                }
            )
        {
            return Err(Error::invalid("invalid gamepad metadata"));
        }
        Ok(event)
    }
    fn event(&self, input: &[u8]) -> Result<InputEvent> {
        let mut event = Self::parse_event(input)?;
        event.adjust_sticks(
            self.options.deadzone,
            self.options.invert_left_y,
            self.options.invert_right_y,
        );
        Ok(event)
    }
    fn provider(&mut self) -> Result<&mut Provider> {
        self.provider
            .as_mut()
            .ok_or_else(|| Error::invalid("stream callback required or already closed"))
    }
}
impl Endpoint for Stream {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "limiter.resolve" => resolve(input),
            "limiter.prepare" => {
                let rate = rate(parse(input)?)?;
                let peer = self.provider()?.peer.clone();
                limiter::prepare(&peer, &self.options.limiter_keys, rate)
            }
            "input.adjust" => json(self.event(input)?),
            "input.slot" => json(self.event(input)?.controller_slot()),
            "input.apply" => {
                let event = self.event(input)?;
                let peer = self.provider()?;
                checked("input.apply", |d| peer.apply(event, d))?;
                Ok(vec![])
            }
            "input.feedback" => {
                let peer = self.provider()?;
                json(checked("input.feedback", |d| peer.poll_feedback(d))?)
            }
            "input.attenuate" => {
                let mut f: Feedback = parse(input)?;
                validate_feedback(&f.events)?;
                for e in &mut f.events {
                    e.effect.attenuate(f.rumble_percent, f.haptics_percent)
                }
                json(f.events)
            }
            "capture.frame" | "capture.encode" => {
                let peer = self.provider()?;
                let frame = checked("capture.frame", |d| peer.capture(d))?;
                match frame {
                    Some(bytes) if method == "capture.encode" => {
                        Ok(checked("video.encode", |d| peer.encode(bytes, d))?.unwrap_or_default())
                    }
                    other => Ok(other.unwrap_or_default()),
                }
            }
            "video.encode" => {
                if input.is_empty() {
                    return Err(Error::invalid("empty video frame"));
                }
                let peer = self.provider()?;
                Ok(
                    checked("video.encode", |d| peer.encode(input.to_vec(), d))?
                        .unwrap_or_default(),
                )
            }
            "native.encode" => native::encode(self.provider()?, input),
            "native.pipeline" => native::capture(self.provider()?, true),
            "native.capture" => native::capture(self.provider()?, false),
            "android.frame" => android::convert(input),
            "android.open" => {
                if self.projection.is_some() {
                    return Err(Error::invalid("close previous projection before reopening"));
                }
                self.projection = Some(android::Projection::open());
                Ok(Vec::new())
            }
            "android.submit" => self
                .projection
                .as_ref()
                .ok_or_else(|| Error::invalid("projection is closed"))?
                .submit(input),
            "android.capture" => self
                .projection
                .as_mut()
                .ok_or_else(|| Error::invalid("projection is closed"))?
                .take(),
            "android.close" => {
                self.projection = None;
                Ok(Vec::new())
            }
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            "gamma.pack" => gamma::pack(input),
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            "gamma.read" => gamma::read(input),
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            "gamma.sample" => gamma::sample(input),
            #[cfg(target_os = "linux")]
            "processor.validate" => {
                let format: host::frame_processor::Format = parse(input)?;
                format.validate().map_err(Error::invalid)?;
                json(format)
            }
            "black.open" => {
                let [width, height]: [u32; 2] = parse(input)?;
                if !(1..=8192).contains(&width) || !(1..=8192).contains(&height) {
                    return Err(Error::invalid("invalid black frame shape"));
                }
                // The host supplies its clock sample on each packet request.
                self.black = Some(BlackFrames::new(width, height, || 0));
                Ok(vec![])
            }
            "black.frame" | "black.packet" => {
                // Validate first so rejected timestamps never advance the source sequence.
                let timestamp = (method == "black.packet")
                    .then(|| parse::<u64>(input))
                    .transpose()?;
                let source = self
                    .black
                    .as_mut()
                    .ok_or_else(|| Error::invalid("black source is not open"))?;
                match checked(method, |d| source.capture(d))? {
                    Some(EncoderFrame::Cpu(mut f)) => {
                        if let Some(timestamp_ns) = timestamp {
                            f.timestamp_ns = timestamp_ns;
                            crate::encoder::media::encode_frame(&EncoderFrame::Cpu(f))
                        } else {
                            Ok(f.bytes)
                        }
                    }
                    _ => Err(Error::failed("missing CPU frame")),
                }
            }
            #[cfg(target_os = "linux")]
            "processor.open" => {
                self.processor = Some(processor::Channel::open(
                    input,
                    self.provider()?.peer.clone(),
                )?);
                Ok(vec![])
            }
            #[cfg(target_os = "linux")]
            "processor.process" => self
                .processor
                .as_mut()
                .ok_or_else(|| Error::invalid("processor is not open"))?
                .process(input),
            #[cfg(target_os = "linux")]
            "processor.serve" => processor::serve(self.provider()?.peer.clone()),
            "cleanup" => {
                self.projection = None;
                self.black = None;
                #[cfg(target_os = "linux")]
                {
                    self.processor = None;
                }
                self.provider
                    .take()
                    .map_or_else(|| Ok(vec![]), |mut p| p.close())
            }
            _ => Err(Error::unsupported()),
        }
    }
}
pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let options: Options = parse(config)?;
    if options
        .limiter_keys
        .iter()
        .any(|key| key.is_empty() || key.contains(['=', '\0']))
    {
        return Err(Error::invalid("invalid child environment key"));
    }
    let layers = options.hooks.build(peer.as_ref())?;
    Ok(Box::new(Stream {
        options,
        provider: peer.map(|peer| Provider {
            layers,
            peer,
            input: false,
            capture: false,
            video: false,
        }),
        black: None,
        projection: None,
        #[cfg(target_os = "linux")]
        processor: None,
    }))
}
#[cfg(test)]
mod tests;
