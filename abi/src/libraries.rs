//! First-party catalog providers. Only the embedding host supplies configuration,
//! caller identity and prefiltered facts. A proposal never executes an action.
use crate::common::*;
use host::{
    client::{self, Entry, Protocol, SessionAction, SessionBindings, SessionFacts, SessionMenu},
    interfaces::worker::{Invocation, Router},
    lifecycle::ProviderScope,
    logging::Logger,
    outcome::Completion,
};
use serde::Deserialize;
use serde_json::{Value, json as value};
use streaming_host_apollo as apollo;
use streaming_host_remote_sessions::{self as remote, Control, RemoteSessions};

mod steam;
#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    protocol_caller: Option<String>,
    steam: Option<steam::Roots>,
    #[serde(default)]
    diagnostics: bool,
}

fn logger(peer: Option<Peer>, module: &'static str) -> Logger {
    Logger::with_diagnostics(move |event| {
        if let Some(peer) = &peer {
            let data = serde_json::to_vec(&value!({"module":module,"event":event}))?;
            peer.invoke("libraries.diagnostic", &data)
                .map_err(|_| std::io::Error::other("catalog diagnostic dropped"))?;
        }
        Ok(())
    })
    .with_owner(module)
}

struct Dialect {
    router: Router<'static>,
    scope: ProviderScope,
}

impl Dialect {
    fn new(provider: impl Protocol, logger: Logger) -> Result<Self> {
        let router = client::worker::router(provider).map_err(Error::failed)?;
        let scope = ProviderScope::new(logger);
        scope.started();
        Ok(Self { router, scope })
    }

    fn dispatch(&mut self, caller: &Option<String>, input: &[u8]) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Request {
            operation: String,
            payload: Value,
        }
        let caller = caller
            .as_ref()
            .ok_or_else(|| Error::invalid("missing protocol caller"))?;
        let Request { operation, payload } = parse(input)?;
        if operation == client::PAGE.method.operation {
            let page: client::Page = serde_json::from_value(payload.clone())?;
            if page
                .offset
                .checked_add(page.entries.len())
                .is_none_or(|end| end > page.total)
                || (page.restricted && (page.total != 0 || page.current.is_some()))
            {
                return Err(Error::invalid("invalid visible catalog page"));
            }
        }
        let reply = self
            .router
            .dispatch_reported(
                Invocation {
                    caller: caller.clone(),
                    operation,
                    payload: serde_json::to_string(&payload)?,
                },
                &self.scope.context(),
            )
            .map_err(Error::failed)?;
        json(Completion {
            result: match reply.result {
                Ok(data) => Ok(serde_json::from_str::<Value>(&data)?),
                Err(e) => Err(e),
            },
            decision: reply.decision,
        })
    }
}

struct Libraries {
    caller: Option<String>,
    bindings: SessionBindings,
    remote: Dialect,
    apollo: Dialect,
    steam: Option<steam::Library>,
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let config: Config = parse(config)?;
    let sink = if config.diagnostics {
        Some(peer.ok_or_else(|| Error::invalid("diagnostics require a peer"))?)
    } else {
        None
    };
    Ok(Box::new(Libraries {
        caller: config.protocol_caller,
        bindings: RemoteSessions
            .manifest()
            .sessions
            .ok_or_else(|| Error::failed("missing remote bindings"))?,
        remote: Dialect::new(RemoteSessions, logger(sink.clone(), remote::MODULE_ID))?,
        apollo: Dialect::new(apollo::Apollo, logger(sink.clone(), apollo::MODULE_ID))?,
        steam: config
            .steam
            .map(|roots| steam::Library::new(roots, logger(sink, "streaming.steam-library")))
            .transpose()?,
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Selector {
    Action(SessionAction),
    Id(u32),
    Uuid(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lookup {
    by: Selector,
    #[serde(default)]
    hidden: Vec<SessionAction>,
    #[serde(default)]
    reconnect: bool,
}

impl Libraries {
    fn action(&self, action: SessionAction) -> Result<Control> {
        self.bindings
            .button(action)
            .and_then(|button| Control::from_id(button.entry.id))
            .ok_or_else(|| Error::failed("missing remote control binding"))
    }

    fn hidden(&self, actions: Vec<SessionAction>) -> Result<Vec<Control>> {
        actions.into_iter().map(|a| self.action(a)).collect()
    }

    fn lookup(&self, query: Lookup) -> Result<Vec<u8>> {
        let control = match query.by {
            Selector::Action(action) => Some(self.action(action)?),
            Selector::Id(id) => Control::from_id(id),
            Selector::Uuid(uuid) => Control::from_uuid(&uuid),
        };
        let Some(control) = control else {
            return json(None::<Entry>);
        };
        json(value!({
            "action": self.bindings.by_id(control.id()),
            "entry": control.entry(),
            "system_key": control.system_key(),
            "available": control.available(&self.hidden(query.hidden)?, query.reconnect),
        }))
    }

    fn catalog(&self, facts: SessionFacts) -> Result<remote::Catalog> {
        Ok(remote::Catalog {
            hidden: self.hidden(facts.hidden)?,
            input: facts.input,
            monitor: facts.monitor,
            custom_monitor: facts.custom_monitor,
            game: facts.game,
            owner: facts.owner,
            launch: facts.launch,
            view: facts.view,
            terminate: facts.terminate,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Menu {
    facts: SessionFacts,
    #[serde(default)]
    occupied: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Leading {
    facts: SessionFacts,
    entries: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Detection {
    path: String,
    #[serde(default)]
    fields: client::Fields,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pacing {
    launch_millihz: u32,
    active: bool,
    limit_framerate: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Access {
    grants: apollo::Grants,
    mask: u32,
}

fn empty<T: serde::Serialize>(input: &[u8], get: impl FnOnce() -> T) -> Result<Vec<u8>> {
    if !input.is_empty() {
        return Err(Error::invalid("expected an empty request"));
    }
    json(get())
}

impl Endpoint for Libraries {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "remote.descriptor" => empty(input, || self.remote.router.descriptor()),
            "remote.dispatch" => self.remote.dispatch(&self.caller, input),
            "remote.control" => self.lookup(parse(input)?),
            "remote.catalog" => {
                let Menu {
                    mut facts,
                    occupied,
                } = parse(input)?;
                let running = facts.running.take();
                let catalog = self.catalog(facts)?;
                let mut entries = catalog.controls();
                if let Some(game) = running
                    && let Some(tile) = catalog.running_tile(&game, occupied)
                {
                    entries.insert(0, tile);
                }
                json(SessionMenu {
                    leading: catalog.leading_controls(&entries),
                    entries,
                })
            }
            "remote.leading_controls" => {
                let Leading { facts, entries } = parse(input)?;
                json(self.catalog(facts)?.leading_controls(&entries))
            }
            "remote.legacy_session_uuids" => empty(input, remote::legacy_session_uuids),
            "remote.reserved_title" => json(remote::reserved_title(&parse::<String>(input)?)),
            "apollo.descriptor" => empty(input, || self.apollo.router.descriptor()),
            "apollo.dispatch" => self.apollo.dispatch(&self.caller, input),
            "apollo.schema" => empty(input, apollo::schema),
            "apollo.detect" => {
                let Detection { path, fields } = parse(input)?;
                json(apollo::detect(&path, |name| {
                    fields.get(name).map(String::as_str)
                }))
            }
            "apollo.is_uuid" => json(apollo::is_uuid(&parse::<String>(input)?)),
            "apollo.special" => json(apollo::special(parse(input)?)),
            "apollo.tile_png" => Ok(apollo::tile_png(parse(input)?).unwrap_or_default().to_vec()),
            "apollo.parse_mode" => json(apollo::parse_mode(&parse::<String>(input)?)),
            "apollo.rules" => {
                let Pacing {
                    launch_millihz,
                    active,
                    limit_framerate,
                } = parse(input)?;
                json(
                    apollo::Pacing {
                        launch_millihz,
                        active,
                        limit_framerate,
                    }
                    .rules(),
                )
            }
            "apollo.grants" => {
                let Access { grants, mask } = parse(input)?;
                json(
                    value!({"allows": grants.allows(mask), "catalog": grants.catalog(), "view": grants.view()}),
                )
            }
            "steam.launch_command" => json(streaming_host_steam_library::launch_command(&parse::<
                String,
            >(
                input
            )?)),
            "steam.default_roots" | "steam.scan" | "steam.discover" | "steam.artwork" => self
                .steam
                .as_ref()
                .ok_or_else(|| Error::invalid("Steam access was not configured by the host"))?
                .call(method, input),
            _ => Err(Error::unsupported()),
        }
    }
}
