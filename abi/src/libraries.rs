//! Read-only first-party protocol metadata. Provider scopes, dispatch and
//! Steam access are separate and require the host-modules feature.
use crate::common::*;
use host::{
    client::{self, Entry, Protocol, SessionAction, SessionBindings, SessionFacts},
    interfaces::{Descriptor, worker::Router},
};
use serde::Deserialize;
use serde_json::{Value, json as value};
use streaming_host_apollo as apollo;
use streaming_host_remote_sessions::{self as remote, Control, RemoteSessions};

#[cfg(feature = "host-modules")]
mod providers;
#[cfg(feature = "host-modules")]
pub use providers::open;
#[cfg(feature = "host-modules")]
mod steam;
#[cfg(all(test, feature = "host-modules"))]
mod tests;
#[cfg(all(test, not(feature = "host-modules")))]
mod tests_metadata;

struct Metadata {
    bindings: SessionBindings,
    remote: Descriptor,
    apollo: Descriptor,
}

#[cfg(not(feature = "host-modules"))]
pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    if peer.is_some() || parse::<Value>(config)? != value!({}) {
        return Err(Error::invalid("catalog metadata expects {} and no peer"));
    }
    // Build the published descriptors from the actual registrations. Drop all
    // handlers here, without starting a scope or accepting a caller identity.
    Ok(Box::new(Metadata::new(
        &client::worker::router(RemoteSessions).map_err(Error::failed)?,
        &client::worker::router(apollo::Apollo).map_err(Error::failed)?,
    )?))
}

impl Metadata {
    fn new(remote: &Router<'_>, apollo: &Router<'_>) -> Result<Self> {
        Ok(Self {
            bindings: RemoteSessions
                .manifest()
                .sessions
                .ok_or_else(|| Error::failed("missing remote bindings"))?,
            remote: remote.descriptor().clone(),
            apollo: apollo.descriptor().clone(),
        })
    }

    fn action(&self, action: SessionAction) -> Result<Control> {
        self.bindings
            .button(action)
            .and_then(|button| Control::from_id(button.entry.id))
            .ok_or_else(|| Error::failed("missing remote control binding"))
    }

    fn hidden(&self, actions: Vec<SessionAction>) -> Result<Vec<Control>> {
        actions.into_iter().map(|a| self.action(a)).collect()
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

impl Endpoint for Metadata {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "remote.descriptor" => empty(input, || &self.remote),
            "apollo.descriptor" => empty(input, || &self.apollo),
            "remote.leading_controls" => {
                let Leading { facts, entries } = parse(input)?;
                json(self.catalog(facts)?.leading_controls(&entries))
            }
            "remote.legacy_session_uuids" => empty(input, remote::legacy_session_uuids),
            "remote.reserved_title" => json(remote::reserved_title(&parse::<String>(input)?)),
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
            _ => Err(Error::unsupported()),
        }
    }
}
