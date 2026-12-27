//! Use the SDK's continuation stack. A callback never receives a continuation pointer.
use super::*;
use host::{
    hooks::Hooks,
    stream::{CaptureHooks, FeedbackHooks, InputHooks, VideoHooks},
};

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Config {
    input: Vec<String>,
    feedback: Vec<String>,
    capture: Vec<String>,
    video: Vec<String>,
    typed_capture: Vec<String>,
    typed_video: Vec<String>,
    guarded: bool,
}

#[derive(Default)]
pub(super) struct Layers {
    pub input: InputHooks,
    pub feedback: FeedbackHooks,
    pub capture: CaptureHooks<Vec<u8>>,
    pub video: VideoHooks<Vec<u8>, Vec<u8>>,
    pub typed: Option<native::Pipeline>,
}

impl Config {
    pub fn build(&self, peer: Option<&Peer>) -> Result<Layers> {
        let capture = stack(peer, "typed_capture", &self.typed_capture, self.guarded)?;
        let video = stack(peer, "typed_video", &self.typed_video, self.guarded)?;
        Ok(Layers {
            input: stack(peer, "input", &self.input, self.guarded)?,
            feedback: stack(peer, "feedback", &self.feedback, self.guarded)?,
            capture: stack(peer, "capture", &self.capture, self.guarded)?,
            video: stack(peer, "video", &self.video, self.guarded)?,
            typed: peer.map(|p| native::Pipeline::new(p, capture, video)),
        })
    }
}

trait Wire: Sized {
    fn send(&self, peer: &Peer, method: &str) -> Result<Vec<u8>>;
    fn decode(data: &[u8]) -> Result<Self>;
}

impl Wire for () {
    fn send(&self, peer: &Peer, method: &str) -> Result<Vec<u8>> {
        peer.invoke(method, &[])
    }
    fn decode(data: &[u8]) -> Result<Self> {
        if !data.is_empty() {
            return Err(Error::invalid("unexpected hook data"));
        }
        Ok(())
    }
}
impl Wire for InputEvent {
    fn send(&self, peer: &Peer, method: &str) -> Result<Vec<u8>> {
        peer.invoke(method, &json(self)?)
    }
    fn decode(data: &[u8]) -> Result<Self> {
        Stream::parse_event(data)
    }
}
impl Wire for Vec<GamepadFeedback> {
    fn send(&self, peer: &Peer, method: &str) -> Result<Vec<u8>> {
        peer.invoke(method, &json(self)?)
    }
    fn decode(data: &[u8]) -> Result<Self> {
        let batch: Self = parse(data)?;
        validate_feedback(&batch)?;
        Ok(batch)
    }
}
impl Wire for Vec<u8> {
    fn send(&self, peer: &Peer, method: &str) -> Result<Vec<u8>> {
        peer.invoke(method, self)
    }
    fn decode(data: &[u8]) -> Result<Self> {
        if data.is_empty() {
            return Err(Error::invalid("empty frame"));
        }
        Ok(data.to_vec())
    }
}
impl Wire for Option<Vec<u8>> {
    fn send(&self, peer: &Peer, method: &str) -> Result<Vec<u8>> {
        peer.invoke(method, self.as_deref().unwrap_or_default())
    }
    fn decode(data: &[u8]) -> Result<Self> {
        Ok(packet(data.to_vec()))
    }
}

impl Wire for EncoderFrame {
    fn send(&self, peer: &Peer, method: &str) -> Result<Vec<u8>> {
        crate::encoder::media::invoke_frame(peer, method, self)
    }
    fn decode(data: &[u8]) -> Result<Self> {
        crate::encoder::media::decode_frame(data)
    }
}
impl Wire for Option<EncoderFrame> {
    fn send(&self, peer: &Peer, method: &str) -> Result<Vec<u8>> {
        match self {
            Some(frame) => frame.send(peer, method),
            None => peer.invoke(method, &[]),
        }
    }
    fn decode(data: &[u8]) -> Result<Self> {
        if data.is_empty() {
            Ok(None)
        } else {
            EncoderFrame::decode(data).map(Some)
        }
    }
}
fn allowed(peer: &Peer, gate: &str) -> bool {
    peer.invoke(gate, &[]).is_ok_and(|reply| reply == b"true")
}

fn stack<I: Wire + 'static, O: Wire + 'static>(
    peer: Option<&Peer>,
    stage: &str,
    ids: &[String],
    guarded: bool,
) -> Result<Hooks<I, ProviderResult<O>>> {
    let mut layers = Hooks::default();
    if ids.len() > 32 {
        return Err(Error::invalid("too many stream hooks"));
    }
    for (index, name) in ids.iter().enumerate() {
        if name.is_empty()
            || name.len() > 64
            || ids[..index].contains(name)
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err(Error::invalid("invalid or repeated stream hook identifier"));
        }
        let peer = peer
            .ok_or_else(|| Error::invalid("stream hooks require a callback"))?
            .clone();
        let prefix = format!("hook.{stage}.{name}");
        let before = format!("{prefix}.before");
        let after = format!("{prefix}.after");
        let gate = format!("{prefix}.active");
        let mut group: Hooks<I, ProviderResult<O>> = Hooks::default();
        if guarded {
            // Guard the handler immediately before entry and again on its return path.
            let check = peer.clone();
            let active = gate.clone();
            install(&mut group, name, peer, before, after, Some(gate));
            group.guard(move || allowed(&check, &active));
        } else {
            install(&mut group, name, peer, before, after, None);
        }
        layers.append(group);
    }
    Ok(layers)
}

fn install<I: Wire + 'static, O: Wire + 'static>(
    group: &mut Hooks<I, ProviderResult<O>>,
    name: &str,
    peer: Peer,
    before: String,
    after: String,
    gate: Option<String>,
) {
    group.push_named(name, move |input, next, d| {
        let reject = |decision: &mut Decision| -> ProviderResult<O> {
            failure("stream.hook", decision);
            Err("stream hook failed or returned an invalid reply".into())
        };
        let Ok(reply) = input.send(&peer, &before) else {
            return reject(d);
        };
        let request = match reply.as_slice() {
            [] => input,
            [1, data @ ..] => match I::decode(data) {
                Ok(i) => i,
                Err(_) => return reject(d),
            },
            [2, data @ ..] => {
                return match O::decode(data) {
                    Ok(o) => d.fulfill(Ok(o)),
                    Err(_) => reject(d),
                };
            }
            _ => return reject(d),
        };
        let output = next.call(request)?;
        if gate.as_ref().is_some_and(|key| !allowed(&peer, key)) {
            return Ok(output);
        }
        let Ok(reply) = output.send(&peer, &after) else {
            return reject(d);
        };
        match reply.as_slice() {
            [] => Ok(output),
            [2, data @ ..] => match O::decode(data) {
                Ok(o) => Ok(o),
                Err(_) => reject(d),
            },
            _ => reject(d),
        }
    });
}
