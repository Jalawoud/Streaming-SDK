use super::*;
use sdk::{
    Contact, Pointer, Request, Tool,
    desktop::{Desktop, Event},
};
use serde_json::{Value, json as obj};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    allow: bool,
}

pub(super) struct Authority {
    config: Config,
    peer: Option<Peer>,
}

impl Authority {
    pub(super) fn approve(&self, operation: &str, details: Value) -> Result<()> {
        let (Some(peer), Some(target)) = (&self.peer, &self.config.target) else {
            return Err(Error::failed(
                "device output requires a trusted peer and target",
            ));
        };
        let request = json(obj!({
            "target": target, "bounds": self.config.bounds, "operation": operation, "details": details
        }))?;
        let reply = peer
            .invoke("output.authorize", &request)
            .map_err(|_| Error::failed("device output authorization callback failed"))?;
        // Serde also accepts positional arrays for Rust structs. Approval must
        // be an explicit named field in a JSON object, without duplicate keys.
        let invalid = || Error::failed("missing or invalid device output authorization");
        if !reply.trim_ascii_start().starts_with(b"{") {
            return Err(invalid());
        }
        let decision: Decision = parse(&reply).map_err(|_| invalid())?;
        if !decision.allow {
            return Err(Error::failed("device output denied by host"));
        }
        Ok(())
    }
}

pub(super) fn empty(input: &[u8]) -> Result<()> {
    if input.is_empty() {
        Ok(())
    } else {
        Err(Error::invalid("expected an empty request"))
    }
}

// Pin a single backend even after partial acceptance. A load failure is the only
// point at which an explicitly selected provider falls back to the bundled one.
pub(super) struct Route<T> {
    pub(super) provider: T,
    pub(super) source: &'static str,
}

impl<T: Default> Default for Route<T> {
    fn default() -> Self {
        Self {
            provider: T::default(),
            source: "bundled",
        }
    }
}

pub(super) fn select<T: Default>(
    slot: &mut Option<Route<T>>,
    authority: &Authority,
    operation: &str,
    input: &[u8],
    module: &streaming_updates::Module<'_>,
    load: fn() -> streaming_updates::Result<T>,
) -> Result<Vec<u8>> {
    empty(input)?;
    if slot.is_some() {
        return Err(Error::failed("device provider already pinned"));
    }
    authority.approve(
        operation,
        obj!({"module": module.id, "contract": module.contract}),
    )?;
    let (provider, source, warning) = match load() {
        Ok(provider) => (provider, "selected", None),
        Err(_) => (
            T::default(),
            "fallback",
            Some("provider selection failed, using bundled implementation"),
        ),
    };
    *slot = Some(Route { provider, source });
    json(obj!({"source": source, "warning": warning}))
}

pub(super) struct Host {
    pointer: Option<Route<Pointer>>,
    desktop: Option<Route<Desktop>>,
    #[cfg(windows)]
    vhf: super::windows::Port,
    authority: Authority,
}

impl Host {
    pub(super) fn new(config: Config, peer: Option<Peer>) -> Self {
        Self {
            pointer: None,
            desktop: None,
            #[cfg(windows)]
            vhf: Default::default(),
            authority: Authority { config, peer },
        }
    }

    pub(super) fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "pointer.select" => select(
                &mut self.pointer,
                &self.authority,
                method,
                input,
                &sdk::POINTER,
                Pointer::selected,
            ),
            "pointer.is_updated" => {
                empty(input)?;
                json(
                    self.pointer
                        .as_ref()
                        .is_some_and(|p| p.provider.is_updated()),
                )
            }
            "pointer.request" | "pointer.convert" | "pointer.bundled" => {
                let mut request = parse::<PointerInput>(input)?.request()?;
                request.bounds = self.authority.config.bounds.unwrap_or_default();
                if method == "pointer.request" {
                    return describe(&request);
                }
                #[cfg(windows)]
                if self.authority.config.bounds.is_none() {
                    return Err(Error::invalid(
                        "Windows pointer conversion requires monitor bounds",
                    ));
                }
                let response = if method == "pointer.bundled" {
                    sdk::platform::convert(&request)
                        .ok_or_else(|| Error::invalid("invalid pointer request"))?
                } else {
                    self.pointer
                        .get_or_insert_with(Default::default)
                        .provider
                        .convert(&request)
                        .map_err(|_| {
                            Error::failed("pointer conversion failed or returned an invalid record")
                        })?
                };
                #[cfg(target_os = "linux")]
                return json(
                    response
                        .events()
                        .iter()
                        .map(|e| obj!({"kind":e.kind, "code":e.code, "value":e.value}))
                        .collect::<Vec<_>>(),
                );
                #[cfg(windows)]
                return super::windows::record(&request, response);
            }
            "desktop.select" => select(
                &mut self.desktop,
                &self.authority,
                method,
                input,
                &sdk::DESKTOP,
                Desktop::selected,
            ),
            "desktop.event" | "desktop.send" | "desktop.submit" => {
                #[cfg(not(windows))]
                if method == "desktop.submit" {
                    return Err(Error::unsupported());
                }
                let event = parse::<DesktopInput>(input)?.event()?;
                let record = obj!({"kind":event.kind,"code":event.code,"down":event.down,"x":event.x,"y":event.y});
                if method == "desktop.event" {
                    return json(record);
                }
                let source = self.desktop.as_ref().map_or("bundled", |d| d.source);
                if method == "desktop.submit" && source != "bundled" {
                    return Err(Error::failed("cannot bypass a pinned desktop selection"));
                }
                self.authority
                    .approve(method, obj!({"event":record,"source":source}))?;
                let route = self.desktop.get_or_insert_with(Default::default);
                #[cfg(windows)]
                if method == "desktop.submit" {
                    return json(sdk::desktop::submit(&event));
                }
                route.provider.send(event).map_err(|e| match e.kind() {
                    std::io::ErrorKind::Unsupported => Error {
                        code: 3,
                        message: "bundled desktop input requires Windows".into(),
                    },
                    std::io::ErrorKind::InvalidInput => Error::invalid("invalid desktop event"),
                    _ => Error::failed(e),
                })?;
                json(())
            }
            #[cfg(windows)]
            _ => self.vhf.call(&self.authority, method, input),
            #[cfg(not(windows))]
            _ => Err(Error::unsupported()),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum DesktopInput {
    Key { code: u16, down: bool },
    Button { code: u16, down: bool },
    Motion { x: i32, y: i32 },
    Wheel { x: i32, y: i32 },
}

impl DesktopInput {
    fn event(self) -> Result<Event> {
        Ok(match self {
            Self::Key { code, down } if (1..=254).contains(&code) => Event::key(code, down),
            Self::Button { code, down } if (1..=5).contains(&code) => Event::button(code, down),
            Self::Motion { x, y } => Event::motion(x, y),
            Self::Wheel { x, y } => Event::wheel(x, y),
            _ => return Err(Error::invalid("invalid desktop key or button")),
        })
    }
}

#[derive(Deserialize)]
#[serde(remote = "sdk::Sample", deny_unknown_fields)]
struct Sample {
    x: u16,
    y: u16,
    #[serde(default)]
    pressure: u16,
    rotation: Option<u16>,
    tilt: Option<u8>,
    #[serde(default)]
    major: u16,
    #[serde(default)]
    minor: u16,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum PointerInput {
    Mouse {
        x: u16,
        y: u16,
    },
    Touch {
        slot: u8,
        #[serde(with = "Phase")]
        phase: sdk::Phase,
        touching: bool,
        #[serde(with = "Sample")]
        sample: sdk::Sample,
        tracking: Option<i32>,
        primary: Option<[u16; 2]>,
    },
    Pen {
        slot: u8,
        #[serde(with = "Phase")]
        phase: sdk::Phase,
        touching: bool,
        #[serde(with = "Sample")]
        sample: sdk::Sample,
        #[serde(default)]
        eraser: bool,
        #[serde(default)]
        buttons: u8,
    },
}

impl PointerInput {
    fn request(self) -> Result<Request> {
        let (slot, phase, contact, tracking, primary) = match self {
            Self::Mouse { x, y } => return Ok(Request::mouse(x, y)),
            Self::Touch {
                slot,
                phase,
                touching,
                sample,
                tracking,
                primary,
            } => {
                let contact = Contact {
                    tool: Tool::Touch(u32::from(slot)),
                    touching,
                    sample,
                };
                (slot, phase, contact, tracking.unwrap_or(-2), primary)
            }
            Self::Pen {
                slot,
                phase,
                touching,
                sample,
                eraser,
                buttons,
            } => {
                let contact = Contact {
                    tool: Tool::Pen { eraser, buttons },
                    touching,
                    sample,
                };
                (slot, phase, contact, 0, None)
            }
        };
        if tracking < -2
            || contact.sample.rotation == Some(u16::MAX)
            || contact.sample.tilt.is_some_and(|t| t > 90)
        {
            return Err(Error::invalid("invalid tracking, rotation or tilt"));
        }
        let mut request = Request::contact(usize::from(slot), contact, phase);
        request.tracking = tracking;
        if let Some([x, y]) = primary {
            request.primary = 1;
            request.primary_x = x;
            request.primary_y = y;
        }
        Ok(request)
    }
}

fn describe(r: &Request) -> Result<Vec<u8>> {
    json(obj!({
        "bounds":r.bounds, "kind":r.kind, "x":r.x, "y":r.y, "pressure":r.pressure,
        "rotation":r.rotation, "major":r.major, "minor":r.minor, "primary_x":r.primary_x,
        "primary_y":r.primary_y, "tracking":r.tracking, "phase":r.phase, "touching":r.touching,
        "eraser":r.eraser, "buttons":r.buttons, "tilt":r.tilt, "slot":r.slot, "primary":r.primary
    }))
}
