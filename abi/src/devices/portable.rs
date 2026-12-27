use super::*;
use crate::keymap::{Model, Sample};
use sdk::{
    dualsense_report::{self, DualSenseReport},
    snapshot::{self, Snapshot},
    usbip::{GamepadDevice, GamepadProfile, PadHandle},
};
use streaming_usbip::Device;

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    pad: u8,
    address: [u8; 6],
    #[serde(default)]
    capabilities: GamepadCapabilities,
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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Controller {
    pad: u8,
    bus_id: String,
    address: [u8; 6],
    #[serde(default)]
    capabilities: GamepadCapabilities,
    profile: Option<Profile>,
    #[cfg(target_os = "macos")]
    #[serde(default)]
    xbox_route: XboxRoute,
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Default, Deserialize, Serialize)]
pub(super) enum XboxRoute {
    #[default]
    Sdl,
    GameController,
}

#[cfg(target_os = "macos")]
impl From<XboxRoute> for sdk::usbip::MacXboxRoute {
    fn from(route: XboxRoute) -> Self {
        match route {
            XboxRoute::Sdl => Self::Sdl,
            XboxRoute::GameController => Self::GameController,
        }
    }
}

pub(super) struct Pad {
    device: GamepadDevice,
    handle: PadHandle,
    host: Host,
}

impl Pad {
    fn open(host: Host, c: Controller) -> Result<Self> {
        let (device, handle) = match c.profile {
            Some(profile) => {
                GamepadDevice::with_profile(profile.0, c.pad, &c.bus_id, c.address, c.capabilities)?
            }
            None => GamepadDevice::new(c.pad, &c.bus_id, c.address, c.capabilities)?,
        };
        #[cfg(target_os = "macos")]
        let device = device.with_mac_xbox_route(c.xbox_route.into());
        host.authorize("pad.open", &c.bus_id, &c)?;
        Ok(Self {
            device,
            handle,
            host,
        })
    }

    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let info = self.device.info();
        match method {
            "pad.apply" => {
                let event = event(input)?;
                self.host.authorize(method, &info.bus_id, event)?;
                self.handle.apply(event)?;
            }
            "pad.apply_sdl" => {
                let sample: Sample = parse(input)?;
                self.host.authorize(method, &info.bus_id, sample)?;
                self.handle.apply_sdl(sample.into())?;
            }
            "pad.transfer" => {
                let request: crate::usbip::TransferRequest = parse(input)?;
                request.transfer()?;
                self.host.authorize(method, &info.bus_id, &request)?;
                return crate::usbip::transfer_request(&mut self.device, &request);
            }
            "pad.feedback" => {
                empty(input)?;
                self.host.authorize(method, &info.bus_id, ())?;
                return json(self.handle.feedback());
            }
            "pad.reads" => {
                empty(input)?;
                return json(self.handle.reads());
            }
            "pad.info" => {
                empty(input)?;
                return crate::usbip::info(&info);
            }
            "pad.profile" => {
                empty(input)?;
                return json(Profile(self.device.profile()));
            }
            _ => return Err(Error::unsupported()),
        }
        Ok(vec![])
    }
}

impl Devices {
    fn report(&mut self) -> Result<&mut (u8, DualSenseReport)> {
        self.report
            .as_mut()
            .ok_or_else(|| Error::invalid("open a DualSense report first"))
    }

    pub(super) fn portable(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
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
            "report.accepts_sensor_command" => {
                json(dualsense_report::accepts_sensor_command(input))
            }
            "report.open" => {
                let c: Report = parse(input)?;
                if c.pad >= 16 || self.report.is_some() {
                    return Err(Error::invalid("invalid or occupied report slot"));
                }
                self.report = Some((c.pad, DualSenseReport::new(c.address, c.capabilities)));
                Ok(vec![])
            }
            "report.apply" => {
                let event = event(input)?;
                let (pad, report) = self.report()?;
                if event.controller_slot() != Some(*pad)
                    || matches!(event, InputEvent::GamepadState{ active_mask, .. } if active_mask & (1 << *pad) == 0)
                {
                    return Err(Error::invalid("wrong or disconnected report slot"));
                }
                report.apply(event)?;
                Ok(vec![])
            }
            "report.input" => {
                empty(input)?;
                Ok(self.report()?.1.input().to_vec())
            }
            "report.feature" => json(self.report()?.1.feature(parse(input)?)),
            "report.output" => json(self.report()?.1.output(input)),
            "report.close" => {
                empty(input)?;
                self.report = None;
                Ok(vec![])
            }
            "profile.from_family" => json(Profile(GamepadProfile::from_family(parse(input)?))),
            "profile.from_sdl" => json(Profile(GamepadProfile::from_sdl(
                parse::<Model>(input)?.into(),
            ))),
            "pad.open" => {
                if self.pad.is_some() {
                    return Err(Error::invalid("close the current pad first"));
                }
                self.pad = Some(Pad::open(self.host()?.clone(), parse(input)?)?);
                Ok(vec![])
            }
            "pad.close" => {
                empty(input)?;
                self.pad = None;
                Ok(vec![])
            }
            _ if method.starts_with("pad.") => self
                .pad
                .as_mut()
                .ok_or_else(|| Error::invalid("open a pad first"))?
                .call(method, input),
            _ => Err(Error::unsupported()),
        }
    }
}
