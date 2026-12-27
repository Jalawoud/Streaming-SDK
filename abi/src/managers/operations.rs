use super::{Manager, settings};
use crate::common::*;
use host::{
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    settings::Field,
    stream::ProviderResult,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use streaming_host_plugins::operation::{Active, Next, Operation};

type Bytes = Vec<u8>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    id: String,
    title: String,
    plugins: Vec<Plugin>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plugin {
    id: String,
    title: String,
    #[serde(default)]
    fields: Vec<Field>,
    #[serde(default)]
    before: bool,
    #[serde(default)]
    after: bool,
    #[serde(default)]
    replace: bool,
}

pub(super) struct Operations {
    active: Option<Active<'static, Bytes, ()>>,
    definitions: BTreeMap<String, Operation<Bytes, (), Value>>,
    peer: Option<Peer>,
}

// Lifetime follows the selected plugin, including partial opens rolled back by the SDK.
struct Instance {
    peer: Peer,
    close: String,
}
impl Drop for Instance {
    fn drop(&mut self) {
        // The notification is best-effort. The endpoint always releases peer ownership.
        let _ = self.peer.invoke(&self.close, &[]);
    }
}
impl Instance {
    fn peer(&self) -> &Peer {
        &self.peer
    }
}

fn transform(
    peer: &Peer,
    method: &str,
    item: &mut Bytes,
    decision: &mut Decision,
    logger: &Logger,
) -> ProviderResult<()> {
    *item = peer.invoke(method, item).map_err(|_| {
        *decision = Decision::explained(
            logger,
            Warning::new(
                "Host plugin callback failed",
                "The linked implementation returned an error",
                "Discard this item. The application chooses how to recover.",
            )
            .for_operation("operation.call", FailureAction::FailOperation),
        );
        "host callback failed"
    })?;
    Ok(())
}

impl Operations {
    pub(super) fn new(peer: Option<Peer>) -> Self {
        Self {
            active: None,
            definitions: BTreeMap::new(),
            peer,
        }
    }

    fn peer(&self) -> Result<Peer> {
        self.peer
            .clone()
            .ok_or_else(|| Error::invalid("operation requires a peer"))
    }

    fn register(&mut self, manager: &Manager, def: Definition) -> Result<Bytes> {
        let peer = self.peer()?;
        let mut builder = manager.operation_for::<Bytes, (), Value>(&def.id, &def.title);
        if def.plugins.len() > 126 {
            return Err(Error::invalid("too many operation plugins"));
        }
        for plugin in def.plugins {
            let Plugin {
                id,
                title,
                fields,
                before,
                after,
                replace,
            } = plugin;
            let peer = peer.clone();
            let prefix = format!("operation.{id}");
            match (replace, before || after) {
                (true, false) => {
                    builder
                        .replace_for(&id, &title, fields, move |snapshot, context, session| {
                            let peer = peer.clone();
                            let logger = context.logger().clone();
                            let method = format!("{prefix}.replace");
                            peer.invoke(
                                &format!("{prefix}.open"),
                                &json(json!({"snapshot":snapshot,"session":session}))?,
                            )?;
                            let instance = Instance {
                                peer,
                                close: format!("{prefix}.close"),
                            };
                            Ok(move |item: &mut Bytes, d: &mut Decision| {
                                transform(instance.peer(), &method, item, d, &logger)?;
                                d.fulfill(Ok(()))
                            })
                        })
                        .map_err(settings)?;
                }
                (false, true) => {
                    builder
                        .decorate_for(&id, &title, fields, move |snapshot, context, session| {
                            let peer = peer.clone();
                            let logger = context.logger().clone();
                            let before_method = format!("{prefix}.before");
                            let after_method = format!("{prefix}.after");
                            peer.invoke(
                                &format!("{prefix}.open"),
                                &json(json!({"snapshot":snapshot,"session":session}))?,
                            )?;
                            let instance = Instance {
                                peer,
                                close: format!("{prefix}.close"),
                            };
                            Ok(
                                move |item: &mut Bytes,
                                      next: Next<'_, Bytes, ()>,
                                      d: &mut Decision| {
                                    if before {
                                        transform(
                                            instance.peer(),
                                            &before_method,
                                            item,
                                            d,
                                            &logger,
                                        )?;
                                    }
                                    next.call(item)?;
                                    if after {
                                        transform(
                                            instance.peer(),
                                            &after_method,
                                            item,
                                            d,
                                            &logger,
                                        )?;
                                    }
                                    Ok(())
                                },
                            )
                        })
                        .map_err(settings)?;
                }
                _ => return Err(Error::invalid("choose replacement or decorator")),
            }
        }
        let op = builder.register().map_err(settings)?;
        self.definitions.insert(def.id, op);
        json(())
    }

    fn definition(&self, id: &str) -> Result<&Operation<Bytes, (), Value>> {
        self.definitions
            .get(id)
            .ok_or_else(|| Error::invalid("unknown operation"))
    }

    fn active(&mut self) -> Result<&mut Active<'static, Bytes, ()>> {
        self.active
            .as_mut()
            .ok_or_else(|| Error::invalid("no active operation"))
    }

    pub(super) fn call(&mut self, manager: &Manager, method: &str, input: &[u8]) -> Result<Bytes> {
        match method {
            "operation.register" => self.register(manager, parse(input)?),
            "operation.select" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Select {
                    id: String,
                    revision: u64,
                    provider: String,
                }
                let Select {
                    id,
                    revision,
                    provider,
                } = parse(input)?;
                json(
                    self.definition(&id)?
                        .select(revision, &provider)
                        .map_err(settings)?,
                )
            }
            "operation.open" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Open {
                    id: String,
                    session: Value,
                }
                if self.active.is_some() {
                    return Err(Error::invalid("operation is already open"));
                }
                let Open { id, session } = parse(input)?;
                let peer = self.peer()?;
                let op = self.definition(&id)?;
                let owner = format!("operation.{id}.owner");
                self.active = Some(
                    op.bind_for(&session, move |item| {
                        *item = peer
                            .invoke(&owner, item)
                            .map_err(|_| "host callback failed")?;
                        Ok(())
                    })
                    .map_err(Error::failed)?,
                );
                json(())
            }
            "operation.call" => {
                let mut item = input.to_vec();
                self.active()?.call(&mut item).map_err(Error::failed)?;
                Ok(item)
            }
            "operation.status" => {
                let active = self.active()?;
                let (id, revision) = active.selected();
                let decorators = active
                    .decorators()
                    .map(|(id, revision)| json!({"id":id,"revision":revision}))
                    .collect::<Vec<_>>();
                json(
                    json!({"provider":id,"revision":revision,"decorators":decorators,"closed":active.is_closed(),
                    "skipped":active.skipped().iter().map(|failure|&failure.id).collect::<Vec<_>>() }),
                )
            }
            "operation.close" => {
                self.active()?.close();
                self.active = None;
                json(())
            }
            _ => Err(Error::unsupported()),
        }
    }
}
