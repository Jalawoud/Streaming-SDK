//! Retain player one across pauses only on this host's endpoint. The SDK
//! route is revocable, and a parked controller never shares a live route.
use super::*;
use host::{
    client::GamepadMode,
    stream::{GamepadFamily, InputProvider},
};
use sdk::{LinuxInput, PlayerOne, PlayerOneRoute, uinput::Device};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Player {
    family: Option<GamepadFamily>,
    #[serde(default)]
    resume: bool,
}

#[derive(Default)]
pub(super) struct State {
    route: Option<(Player, PlayerOneRoute)>,
    parked: Option<(Player, PlayerOne)>,
    device: Option<Local>,
}

impl State {
    pub(super) fn start(
        &mut self,
        host: &Host,
        gamepad: GamepadMode,
        pcm_negotiated: bool,
        player: Option<Player>,
    ) -> Result<Box<dyn InputProvider>> {
        if let Some(p) = player
            && (gamepad == GamepadMode::Disabled
                || p.resume != self.parked.is_some()
                || self
                    .parked
                    .as_ref()
                    .is_some_and(|(prior, _)| prior.family != p.family))
        {
            return Err(Error::invalid(
                "player one requires an enabled, matching new or parked slot",
            ));
        }
        let input = LinuxInput::open(host.logger.clone(), pcm_negotiated)?.with_gamepad(gamepad);
        self.route = player.map(|p| {
            let pad = match self.parked.take() {
                Some((_, retained)) => retained,
                None => PlayerOne::for_family(p.family),
            };
            (p, PlayerOneRoute::new(pad, &host.logger))
        });
        Ok(Box::new(input.with_player_one(
            self.route.as_ref().map(|(_, r)| r.clone()),
        )))
    }

    pub(super) fn retire(&mut self) {
        self.route = None;
    }

    pub(super) fn call(
        &mut self,
        host: Option<&Host>,
        method: &str,
        input: &[u8],
    ) -> Result<Vec<u8>> {
        let host = host.ok_or_else(|| Error::failed("trusted Linux input host required"))?;
        match method {
            "player.park" => {
                empty(input)?;
                let (player, route) = self
                    .route
                    .as_ref()
                    .ok_or_else(|| Error::invalid("no player one route"))?;
                host.authorize(method, player, ())?;
                if let Some(pad) = route.park() {
                    self.parked = Some((*player, pad));
                    return json(true);
                }
                return json(false);
            }
            "player.release" => {
                empty(input)?;
                self.parked = None;
            }
            "uinput.open" => {
                if self.device.is_some() {
                    return Err(Error::invalid("destroy the current device first"));
                }
                self.device = Some(Local::open(host, parse(input)?)?);
            }
            "uinput.destroy" => {
                empty(input)?;
                self.destroy()?;
            }
            _ => self
                .device
                .as_mut()
                .ok_or_else(|| Error::invalid("open a Linux input device first"))?
                .call(host, method, input)?,
        }
        Ok(vec![])
    }

    fn destroy(&mut self) -> Result<()> {
        if let Some(mut local) = self.device.take() {
            let release = local.device.release(&local.held);
            let destroy = local.device.destroy();
            if let Err(error) = release.and(destroy) {
                let _ = local.logger.log_warning(
                    "Linux input cleanup was incomplete",
                    "The virtual input device could not release all controls or confirm destruction",
                    "The endpoint closed its device descriptor",
                );
                return Err(error.into());
            }
        }
        Ok(())
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = self.destroy();
    }
}

type Axis = (u16, i32, i32);

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Layout {
    Basic {
        relative: Vec<u16>,
    },
    Gamepad {
        axes: Vec<Axis>,
        identity: (u16, u16, u16),
        force_feedback: bool,
    },
    Digitizer {
        axes: Vec<Axis>,
        direct: bool,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct DeviceSpec {
    name: String,
    keys: Vec<u16>,
    layout: Layout,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Key {
    code: u16,
    pressed: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Movement {
    code: u16,
    value: i32,
}

struct Local {
    spec: DeviceSpec,
    held: BTreeSet<u16>,
    device: Device,
    logger: Logger,
}

impl Local {
    fn open(host: &Host, spec: DeviceSpec) -> Result<Self> {
        let DeviceSpec { name, keys, layout } = &spec;
        if name.trim().is_empty()
            || name.len() >= libc::UINPUT_MAX_NAME_SIZE
            || name.chars().any(char::is_control)
        {
            return Err(Error::invalid("invalid uinput name"));
        }
        host.authorize("uinput.open", "linux.uinput", &spec)?;
        let device = match layout {
            Layout::Basic { relative } => Device::open(name, keys.iter().copied(), relative)?,
            Layout::Gamepad {
                axes,
                identity,
                force_feedback,
            } => Device::gamepad(name, keys, axes, *identity, *force_feedback)?,
            Layout::Digitizer { axes, direct } => Device::digitizer(name, keys, axes, *direct)?,
        };
        Ok(Self {
            spec,
            device,
            logger: host.logger.clone(),
            held: BTreeSet::new(),
        })
    }

    fn call(&mut self, host: &Host, method: &str, input: &[u8]) -> Result<()> {
        match method {
            "uinput.key" => {
                let key: Key = parse(input)?;
                if !self.spec.keys.contains(&key.code) {
                    return Err(Error::invalid("key outside device layout"));
                }
                host.authorize(method, &self.spec, &key)?;
                self.device.key(key.code, key.pressed)?;
                if key.pressed {
                    self.held.insert(key.code);
                } else {
                    self.held.remove(&key.code);
                }
            }
            "uinput.absolute" | "uinput.relative" => {
                let motion: Movement = parse(input)?;
                let absolute = method == "uinput.absolute";
                let allowed = match &self.spec.layout {
                    Layout::Basic { relative } => !absolute && relative.contains(&motion.code),
                    Layout::Digitizer { axes, .. } | Layout::Gamepad { axes, .. } => {
                        absolute && axes.iter().any(|(code, _, _)| *code == motion.code)
                    }
                };
                if !allowed {
                    return Err(Error::invalid("axis outside device layout"));
                }
                host.authorize(method, &self.spec, &motion)?;
                if absolute {
                    self.device.absolute(motion.code, motion.value)?;
                } else {
                    self.device.relative(motion.code, motion.value)?;
                }
            }
            "uinput.sync" => {
                empty(input)?;
                host.authorize(method, &self.spec, ())?;
                self.device.sync()?;
            }
            "uinput.release" => {
                let release =
                    parse::<Option<BTreeSet<u16>>>(input)?.unwrap_or_else(|| self.held.clone());
                if !release.is_subset(&self.held) {
                    return Err(Error::invalid("key not held by this device"));
                }
                host.authorize(method, &self.spec, &release)?;
                self.device.release(&release)?;
                self.held.retain(|code| !release.contains(code));
            }
            _ => return Err(Error::unsupported()),
        }
        Ok(())
    }
}
