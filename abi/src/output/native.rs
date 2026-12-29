use super::*;
use sdk::{Pointer, desktop::Desktop};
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
                values::pointer(method, input, self.authority.config.bounds, |request| {
                    self.pointer
                        .get_or_insert_with(Default::default)
                        .provider
                        .convert(request)
                })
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
                let (event, record) = values::desktop(input)?;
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
