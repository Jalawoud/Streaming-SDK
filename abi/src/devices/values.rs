//! In-memory packet, snapshot and controller profile conversions.
use crate::{common::*, keymap::Model};
use host::stream::InputEvent;
use serde::{Deserialize, Serialize};
use serde_json::json as object;
use streaming_host_input_devices::{
    self as sdk, dualsense_report,
    snapshot::{self, Snapshot},
    usbip::GamepadProfile,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Packet {
    kind: u32,
    data: Vec<u8>,
}

#[derive(Deserialize, Serialize, Default)]
#[serde(remote = "Snapshot", deny_unknown_fields, default)]
struct State {
    buttons: u32,
    lt: u8,
    rt: u8,
    x: i16,
    y: i16,
    rx: i16,
    ry: i16,
}

#[derive(Deserialize, Serialize)]
#[serde(transparent)]
struct SampleState(#[serde(with = "State")] Snapshot);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Update {
    snapshot: SampleState,
    event: InputEvent,
}

#[derive(Deserialize, Serialize)]
#[serde(remote = "GamepadProfile")]
enum ProfileName {
    XboxOne,
    XboxSeries,
    DualShock4,
    DualSense,
    SwitchPro,
    Steam,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(transparent)]
pub(super) struct Profile(#[serde(with = "ProfileName")] pub(super) GamepadProfile);

#[cfg(not(feature = "host-modules"))]
pub fn open(config: &[u8], _peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    open_values(config, call)
}

pub(super) fn empty(input: &[u8]) -> Result<()> {
    if input.is_empty() {
        Ok(())
    } else {
        Err(Error::invalid("expected empty input"))
    }
}

pub(super) fn call(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "decode" => {
            let Packet { kind, data } = parse(input)?;
            use sdk::Packet::*;
            json(match sdk::decode(kind, &data) {
                Event(e) => object!({"packet":"event","event":e}),
                Unsupported => object!({"packet":"unsupported"}),
                Ignored => object!({"packet":"ignored"}),
                Invalid => object!({"packet":"invalid"}),
            })
        }
        "snapshot.hat" => json(parse::<SampleState>(input)?.0.hat()),
        "snapshot.updated" => {
            let update: Update =
                parse(input).map_err(|_| Error::invalid("invalid snapshot update"))?;
            json(update.snapshot.0.updated(update.event)?.map(SampleState))
        }
        "snapshot.buttons" => {
            empty(input)?;
            json(snapshot::BUTTONS)
        }
        "report.descriptor" => {
            empty(input)?;
            Ok(dualsense_report::DESCRIPTOR.to_vec())
        }
        "report.accepts_sensor_command" => json(dualsense_report::accepts_sensor_command(input)),
        "profile.from_family" => json(Profile(GamepadProfile::from_family(parse(input)?))),
        "profile.from_sdl" => json(Profile(GamepadProfile::from_sdl(
            parse::<Model>(input)?.into(),
        ))),
        _ => Err(Error::unsupported()),
    }
}
