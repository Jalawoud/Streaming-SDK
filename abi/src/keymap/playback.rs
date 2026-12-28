//! Client keyboard, device package and playback policy calls.
use super::*;
use streaming_client_input::{self as client, package, policy};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    held_ns: Option<u64>,
    buttons: u32,
    mapped: u32,
    lx: i16,
    ly: i16,
    enabled: bool,
    mouse: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Button {
    which: u8,
    swap: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wheel {
    value: i32,
    reverse: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Motors {
    kind: u32,
    low: u16,
    high: u16,
    duration_ms: u16,
}

fn provider(input: &[u8], raw: bool) -> Result<Vec<u8>> {
    let id: String = parse(input)?;
    if !streaming_client_sdk::launch::identifier(&id) {
        return Err(Error::invalid("invalid input provider identifier"));
    }
    let selected = package::provider(&id);
    if raw {
        return Ok(selected.map_or_else(Vec::new, |file| file.bytes.clone()));
    }
    match selected {
        Some(file) => {
            let path = file
                .path
                .to_str()
                .ok_or_else(|| Error::failed("non-UTF-8 input provider path"))?;
            json(json!({"version":file.version,"path":path,"size":file.bytes.len()}))
        }
        None => json(()),
    }
}

fn waveform(input: &[u8]) -> Result<Vec<u8>> {
    let (sequence, samples) = input
        .split_first_chunk()
        .ok_or_else(|| Error::invalid("missing waveform sequence"))?;
    if !samples.len().is_multiple_of(4) || samples.len() / 4 > usize::from(u16::MAX) {
        return Err(Error::invalid("expected at most 65535 stereo S16 frames"));
    }
    let mut scratch = vec![0; samples.len()];
    Ok(policy::waveform(u32::from_le_bytes(*sequence), samples, &mut scratch).to_vec())
}

pub(super) fn share(name: &str) -> Result<Shared> {
    use crate::updates::ModuleGrant;
    match name {
        "client_input" => ModuleGrant::share(client::CLIENT.id, "client", |_| Ok(client::CLIENT)),
        "client_input_package" => {
            ModuleGrant::share(package::PACKAGE.id, "client", |_| Ok(package::PACKAGE))
        }
        "client_input_policy" => {
            ModuleGrant::share(policy::MODULE.id, "client", |_| Ok(policy::MODULE))
        }
        _ => Err(Error::unsupported()),
    }
}

pub(super) fn call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "bundled_client" => {
            empty(input)?;
            json(client::bundled_client())
        }
        "client" => {
            empty(input)?;
            let keys: Vec<_> = (0..512)
                .filter_map(|s| client::vk(s).map(|vk| (s, vk)))
                .collect();
            json(keys)
        }
        "vk" => json(client::vk(parse(input)?)),
        "package.provider" => provider(input, false),
        "package.provider_bytes" => provider(input, true),
        "policy.prepare" => {
            empty(input)?;
            policy::prepare();
            Ok(Vec::new())
        }
        "policy.disconnect" => json(policy::disconnect(parse(input)?)),
        "policy.controller" => {
            let frame: Frame = parse(input)?;
            let m = policy::controller(policy::Frame {
                held_ns: frame.held_ns.unwrap_or(u64::MAX),
                buttons: frame.buttons,
                mapped: frame.mapped,
                lx: frame.lx,
                ly: frame.ly,
                enabled: frame.enabled.into(),
                mouse: frame.mouse.into(),
            });
            json(json!({"x":m.x,"y":m.y,"hold":m.hold!=0,"mouse":m.mouse!=0,
                            "left":m.left!=0,"right":m.right!=0,"stats":m.stats!=0}))
        }
        "policy.shortcut" => json(policy::shortcut(parse(input)?)),
        "policy.button" => {
            let Button { which, swap } = parse(input)?;
            json(policy::button(which, swap))
        }
        "policy.wheel" => {
            let Wheel { value, reverse } = parse(input)?;
            json(policy::wheel(value, reverse))
        }
        "policy.motors" => {
            let Motors {
                kind,
                low,
                high,
                duration_ms,
            } = parse(input)?;
            let m = policy::motors(kind, low, high, duration_ms);
            json(json!({"low":m.low,"high":m.high,"duration_ms":m.duration_ms}))
        }
        "policy.waveform" => waveform(input),
        _ => Err(Error::unsupported()),
    }
}
