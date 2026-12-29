//! Full host configuration, authenticated protocol dispatch and Steam policy.
use super::*;
use host::{
    client::SessionMenu, interfaces::worker::Invocation, lifecycle::ProviderScope, logging::Logger,
    outcome::Completion,
};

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
    metadata: Metadata,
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
    let remote = Dialect::new(RemoteSessions, logger(sink.clone(), remote::MODULE_ID))?;
    let apollo = Dialect::new(apollo::Apollo, logger(sink.clone(), apollo::MODULE_ID))?;
    Ok(Box::new(Libraries {
        caller: config.protocol_caller,
        metadata: Metadata::new(&remote.router, &apollo.router)?,
        remote,
        apollo,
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

impl Metadata {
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
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Menu {
    facts: SessionFacts,
    #[serde(default)]
    occupied: Vec<u32>,
}

impl Endpoint for Libraries {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "remote.dispatch" => self.remote.dispatch(&self.caller, input),
            "remote.control" => self.metadata.lookup(parse(input)?),
            "remote.catalog" => {
                let Menu {
                    mut facts,
                    occupied,
                } = parse(input)?;
                let running = facts.running.take();
                let catalog = self.metadata.catalog(facts)?;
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
            "apollo.dispatch" => self.apollo.dispatch(&self.caller, input),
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
            _ => self.metadata.call(method, input),
        }
    }
}
