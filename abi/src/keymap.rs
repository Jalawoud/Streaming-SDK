//! Keyboard snapshots, SDL mapping and signed playback policy. The application
//! retains device ownership, input focus, grants, timers and packet delivery.
use crate::common::*;
use serde::{Deserialize, Serialize};
use serde_json::json;
use streaming_input::{
    self as sdk, package, policy,
    sdl::{SdlGamepad, SdlModel},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Keymap {}

pub fn open(config: &[u8], _peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    Ok(Box::new(parse::<Keymap>(config)?))
}

// Share one model vocabulary with the host's gamepad profile input.
#[derive(Deserialize, Serialize)]
#[serde(remote = "SdlModel", rename_all = "snake_case")]
enum ModelName {
    Unknown,
    #[serde(rename = "xbox_360")]
    Xbox360,
    XboxOne,
    XboxSeries,
    #[serde(rename = "dualshock_3")]
    DualShock3,
    #[serde(rename = "dualshock_4")]
    DualShock4,
    #[serde(rename = "dualsense")]
    DualSense,
    SwitchPro,
    JoyCon,
    Steam,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct Model(#[serde(with = "ModelName")] SdlModel);

impl From<Model> for SdlModel {
    fn from(model: Model) -> Self {
        model.0
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Identity {
    sdl: u8,
    kind: i32,
    #[serde(default)]
    vid: u16,
    #[serde(default)]
    pid: u16,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sample {
    buttons: u32,
    axes: [i16; 6],
}

impl From<Sample> for SdlGamepad {
    fn from(sample: Sample) -> Self {
        Self {
            buttons: sample.buttons,
            axes: sample.axes,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    sample: Sample,
    pad: u8,
    active_mask: u16,
}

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

fn empty(input: &[u8]) -> Result<()> {
    if !input.is_empty() {
        return Err(Error::invalid("expected empty input"));
    }
    Ok(())
}

impl Endpoint for Keymap {
    fn share(&self, name: &str) -> Result<Shared> {
        use crate::updates::ModuleGrant;
        match name {
            "host_input" => ModuleGrant::share(sdk::HOST.id, "host", |_| Ok(sdk::HOST)),
            "client_input" => ModuleGrant::share(sdk::CLIENT.id, "client", |_| Ok(sdk::CLIENT)),
            "client_input_package" => {
                ModuleGrant::share(package::PACKAGE.id, "client", |_| Ok(package::PACKAGE))
            }
            "client_input_policy" => {
                ModuleGrant::share(policy::MODULE.id, "client", |_| Ok(policy::MODULE))
            }
            _ => Err(Error::unsupported()),
        }
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "bundled_client" => {
                empty(input)?;
                json(sdk::bundled_client())
            }
            "client" => {
                empty(input)?;
                let keys: Vec<_> = (0..512)
                    .filter_map(|s| sdk::vk(s).map(|vk| (s, vk)))
                    .collect();
                json(keys)
            }
            "bundled_keys" => {
                empty(input)?;
                json(sdk::BUNDLED_KEYS)
            }
            "keys" => {
                empty(input)?;
                json(&*sdk::KEYS)
            }
            "vk" => json(sdk::vk(parse(input)?)),
            "package.provider" => provider(input, false),
            "package.provider_bytes" => provider(input, true),
            "sdl.model" => {
                let Identity {
                    sdl,
                    kind,
                    vid,
                    pid,
                } = parse(input)?;
                json(Model(match sdl {
                    2 => SdlModel::from_sdl2(kind, vid, pid),
                    3 => SdlModel::from_sdl3(kind, vid, pid),
                    _ => return Err(Error::invalid("expected SDL version 2 or 3")),
                }))
            }
            "sdl.moonlight" => {
                let pad = SdlGamepad::from(parse::<Sample>(input)?).moonlight();
                json(json!({"buttons":pad.buttons,"triggers":pad.triggers,"sticks":pad.sticks}))
            }
            "sdl.moonlight_body" => {
                let Body {
                    sample,
                    pad,
                    active_mask,
                } = parse(input)?;
                SdlGamepad::from(sample)
                    .moonlight_body(pad, active_mask)
                    .map(Vec::from)
                    .ok_or_else(|| Error::invalid("controller slot must be 0 through 15"))
            }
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
}

#[cfg(test)]
mod tests;
