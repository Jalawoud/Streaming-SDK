mod around;
mod media;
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
use std::{collections::BTreeMap, sync::Arc};
use streaming_host_plugins::operation::{Active, Next, Operation};

type Bytes = Vec<u8>;
struct Item {
    data: Bytes,
    resource: Option<Resource>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    id: String,
    title: String,
    plugins: Vec<Plugin>,
    #[serde(default)]
    framed: bool,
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
    #[serde(default)]
    around: bool,
}

struct Session {
    data: Value,
    pin: Option<Resource>,
}
impl Session {
    fn start(
        &self,
        peer: &Peer,
        method: &str,
        snapshot: Option<&host::settings::Snapshot>,
        context: &host::lifecycle::ProviderContext,
    ) -> Result<()> {
        let pin = self
            .pin
            .as_ref()
            .map(|r| View::new("session", r.kind(), r.address(), r.len()));
        crate::state::context::run_with_views(
            peer,
            method,
            &json(json!({"snapshot":snapshot,"session":self.data}))?,
            context,
            pin.as_slice(),
        )?;
        Ok(())
    }
}

#[derive(Default, Clone)]
struct Definitions {
    media: BTreeMap<String, Arc<media::Registered>>,
    bytes: BTreeMap<String, Arc<DefinitionHandle>>,
}
pub(super) struct Operations {
    definitions: Definitions,
    running: Option<media::Running>,
    last: Value,
    active: Option<Active<'static, Item, bool>>,
    framed: bool,

    peer: Option<Peer>,
}

struct DefinitionHandle {
    op: Operation<Item, bool, Session>,
    framed: bool,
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

fn receive(
    peer: &Peer,
    method: &str,
    item: &mut Bytes,
    framed: bool,
    owner: Option<&Resource>,
) -> Result<bool> {
    let mut reply = match owner {
        None => peer.invoke(method, item)?,
        Some(pin) => peer.invoke_borrowed(
            method,
            item,
            &[View::new("item", pin.kind(), pin.address(), pin.len())],
        )?,
    };
    if framed {
        match reply.as_slice() {
            [0] => return Ok(false),
            [2, a, b, c, d] => {
                let code = i32::from_le_bytes([*a, *b, *c, *d]);
                if code < 0 {
                    return Err(Error {
                        code,
                        message: "host callback failed".into(),
                    });
                }
                return Err(Error::invalid("expected a negative callback failure"));
            }
            [1, ..] => {
                reply.remove(0);
            }
            _ => return Err(Error::invalid("invalid delivery marker")),
        }
    }
    *item = reply;
    Ok(true)
}

fn withhold(logger: &Logger, d: &mut Decision) {
    *d = Decision::explained(
        logger,
        Warning::new(
            "A host decorator withheld the output",
            "The return callback reported idle after delivery",
            "The application receives no item for this call",
        )
        .for_operation("operation.call", FailureAction::Degrade),
    );
}

fn transform(
    peer: &Peer,
    method: &str,
    item: &mut Bytes,
    decision: &mut Decision,
    logger: &Logger,
    framed: bool,
    owner: Option<&Resource>,
) -> ProviderResult<bool> {
    let delivered = receive(peer, method, item, framed, owner).inspect_err(|_| {
        *decision = Decision::explained(
            logger,
            Warning::new(
                "Host plugin callback failed",
                "The linked implementation returned an error",
                "Discard this item. The application chooses how to recover.",
            )
            .for_operation("operation.call", FailureAction::FailOperation),
        );
    })?;
    Ok(delivered)
}

fn failure_details(failure: &streaming_host_plugins::operation::Failure) -> Value {
    // Preserve typed callback codes without exposing private implementation messages.
    let mut details =
        json!({"decision":failure.decision,"id":failure.id,"violation":failure.violation});
    if let Some(cause) = std::error::Error::source(failure).and_then(|e| e.downcast_ref::<Error>())
    {
        details["cause_code"] = json!(cause.code);
    }
    details
}

fn record_failure(last: &mut Value, failure: streaming_host_plugins::operation::Failure) -> Error {
    *last = failure_details(&failure);
    last["delivered"] = json!(false);
    Error::failed(failure)
}

impl Operations {
    pub(super) fn new(peer: Option<Peer>) -> Self {
        Self {
            running: None,
            last: Value::Null,
            active: None,
            framed: false,
            definitions: Definitions::default(),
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
        let framed = def.framed;
        let mut builder = manager.operation_for::<Item, bool, Session>(&def.id, &def.title);
        builder.delivered_when(|delivered| *delivered);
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
                around,
            } = plugin;
            if around && (replace || before || after || !framed) {
                return Err(Error::invalid(
                    "around requires framed delivery and exclusive decoration",
                ));
            }
            let peer = peer.clone();
            let prefix = format!("operation.{id}");
            match (replace, before || after || around) {
                (true, false) => {
                    builder
                        .replace_for(&id, &title, fields, move |snapshot, context, session| {
                            let peer = peer.clone();
                            let logger = context.logger().clone();
                            let method = format!("{prefix}.replace");
                            session.start(
                                &peer,
                                &format!("{prefix}.open"),
                                Some(snapshot),
                                context,
                            )?;
                            let instance = Instance {
                                peer,
                                close: format!("{prefix}.close"),
                            };
                            Ok(move |item: &mut Item, d: &mut Decision| {
                                let delivered = transform(
                                    instance.peer(),
                                    &method,
                                    &mut item.data,
                                    d,
                                    &logger,
                                    framed,
                                    item.resource.as_ref(),
                                )?;
                                d.fulfill(Ok(delivered))
                            })
                        })
                        .map_err(settings)?;
                }
                (false, true) => {
                    builder
                        .decorate_for(&id, &title, fields, move |snapshot, context, session| {
                            let peer = peer.clone();
                            let logger = context.logger().clone();
                            let around_method = format!("{prefix}.around");
                            let before_method = format!("{prefix}.before");
                            let after_method = format!("{prefix}.after");
                            session.start(
                                &peer,
                                &format!("{prefix}.open"),
                                Some(snapshot),
                                context,
                            )?;
                            let instance = Instance {
                                peer,
                                close: format!("{prefix}.close"),
                            };
                            Ok(
                                move |item: &mut Item,
                                      next: Next<'_, Item, bool>,
                                      d: &mut Decision| {
                                    if around {
                                        let pin = item.resource.clone();
                                        let data = std::mem::take(&mut item.data);
                                        let output = around::invoke(
                                            instance.peer(),
                                            &around_method,
                                            &data,
                                            pin.as_ref(),
                                            &logger,
                                            d,
                                            |input| {
                                                item.data = input.to_vec();
                                                let delivered = next.call(item)?;
                                                Ok(delivered
                                                    .then(|| std::mem::take(&mut item.data)))
                                            },
                                        )?;
                                        if let Some(bytes) = output {
                                            item.data = bytes;
                                            return Ok(true);
                                        }
                                        return Ok(false);
                                    }
                                    if before
                                        && !transform(
                                            instance.peer(),
                                            &before_method,
                                            &mut item.data,
                                            d,
                                            &logger,
                                            framed,
                                            item.resource.as_ref(),
                                        )?
                                    {
                                        return d.fulfill(Ok(false));
                                    }
                                    let delivered = next.call(item)?;
                                    if delivered
                                        && after
                                        && !transform(
                                            instance.peer(),
                                            &after_method,
                                            &mut item.data,
                                            d,
                                            &logger,
                                            framed,
                                            item.resource.as_ref(),
                                        )?
                                    {
                                        withhold(&logger, d);
                                        return Ok(false);
                                    }
                                    Ok(delivered)
                                },
                            )
                        })
                        .map_err(settings)?;
                }
                _ => return Err(Error::invalid("choose replacement or decorator")),
            }
        }
        let op = builder.register().map_err(settings)?;
        self.definitions
            .bytes
            .insert(def.id, Arc::new(DefinitionHandle { op, framed }));
        json(())
    }

    fn definition(&self, id: &str) -> Result<&DefinitionHandle> {
        self.definitions
            .bytes
            .get(id)
            .map(Arc::as_ref)
            .ok_or_else(|| Error::invalid("unknown operation"))
    }

    fn active(&mut self) -> Result<&mut Active<'static, Item, bool>> {
        self.active
            .as_mut()
            .ok_or_else(|| Error::invalid("no active operation"))
    }

    pub(super) fn call(&mut self, manager: &Manager, method: &str, input: &[u8]) -> Result<Bytes> {
        match method {
            "operation.register_capture" | "operation.register_video" => {
                let def: Definition = parse(input)?;
                let id = def.id.clone();
                let operation = media::Registered::register(
                    manager,
                    def,
                    self.peer()?,
                    method == "operation.register_capture",
                )?;
                self.definitions.media.insert(id, Arc::new(operation));
                json(())
            }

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
                if let Some(op) = self.definitions.media.get(&id) {
                    return op.select(revision, &provider);
                }
                json(
                    self.definition(&id)?
                        .op
                        .select(revision, &provider)
                        .map_err(settings)?,
                )
            }
            _ => self.run(method, input),
        }
    }

    pub(super) fn share(&self) -> Shared {
        Shared::new(self.definitions.clone())
    }

    pub(super) fn import(peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
        let defs = shared::<Definitions>()
            .ok_or_else(|| Error::invalid("operations capability required"))?;
        let mut ops = Self::new(peer);
        ops.definitions = (*defs).clone();
        Ok(Box::new(ops))
    }

    fn run(&mut self, method: &str, input: &[u8]) -> Result<Bytes> {
        match method {
            "operation.last" => json(&self.last),
            "operation.open" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Open {
                    id: String,
                    session: Value,
                    session_slot: Option<String>,
                    #[serde(default)]
                    owner_factory: bool,
                }
                if self.active.is_some() || self.running.is_some() {
                    return Err(Error::invalid("operation is already open"));
                }
                let Open {
                    id,
                    session: data,
                    session_slot,
                    owner_factory,
                } = parse(input)?;
                let session = Session {
                    data,
                    pin: session_slot
                        .map(|slot| resource(&slot, "operation.session"))
                        .transpose()?,
                };
                let peer = self.peer()?;
                self.last = Value::Null;
                if let Some(op) = self.definitions.media.get(&id) {
                    if owner_factory {
                        return Err(Error::invalid("media already uses its typed factory"));
                    }
                    self.running = Some(
                        op.open(&id, &session, peer)
                            .map_err(|failure| record_failure(&mut self.last, failure))?,
                    );
                    return json(());
                }
                let definition = self.definition(&id)?;
                let framed = definition.framed;
                let owner = format!("operation.{id}.owner");
                let active = if owner_factory {
                    if !framed {
                        return Err(Error::invalid("owner_factory requires a framed operation"));
                    }
                    definition.op.open_for(&session, |context| {
                        around::open_owner(peer, &id, &session, context)
                    })
                } else {
                    definition.op.bind_for(&session, move |item| {
                        Ok(receive(
                            &peer,
                            &owner,
                            &mut item.data,
                            framed,
                            item.resource.as_ref(),
                        )?)
                    })
                }
                .map_err(|failure| record_failure(&mut self.last, failure))?;
                self.framed = framed;
                self.active = Some(active);
                json(())
            }
            "operation.call" | "operation.call_item" => {
                let opaque = method == "operation.call_item";
                if opaque && (self.running.is_some() || !self.framed) {
                    return Err(Error::invalid("call_item requires a framed byte operation"));
                }
                if let Some(media) = self.running.as_mut() {
                    return media.submit(input, &mut self.last);
                }
                let mut item = if opaque {
                    let slot: String = parse(input)?;
                    Item {
                        data: Vec::new(),
                        resource: Some(resource(&slot, "operation.item")?),
                    }
                } else {
                    Item {
                        data: input.to_vec(),
                        resource: None,
                    }
                };
                match self.active()?.call(&mut item) {
                    Ok(done) => {
                        self.last = json!({"decision":done.decision,"delivered":done.result});
                        if self.framed {
                            if !done.result {
                                return Ok(vec![0]);
                            }
                            item.data.insert(0, 1);
                        }
                    }
                    Err(failure) => {
                        return Err(record_failure(&mut self.last, failure));
                    }
                }
                Ok(item.data)
            }
            "operation.status" => {
                if let Some(media) = self.running.as_ref() {
                    return media.status();
                }
                status(self.active()?)
            }
            "operation.close" => {
                if self.running.take().is_some() {
                    return json(());
                }
                self.active()?.close();
                self.active = None;
                json(())
            }
            _ => Err(Error::unsupported()),
        }
    }
}

fn status<T, R>(active: &Active<'_, T, R>) -> Result<Bytes> {
    let (id, revision) = active.selected();
    let decorators = active
        .decorators()
        .map(|(id, revision)| json!({"id":id,"revision":revision}))
        .collect::<Vec<_>>();
    json(
        json!({"provider":id,"revision":revision,"decorators":decorators,"closed":active.is_closed(),
                    "skipped_details":active.skipped().iter().map(failure_details).collect::<Vec<_>>(),
                    "skipped":active.skipped().iter().map(|failure|&failure.id).collect::<Vec<_>>() }),
    )
}

impl Endpoint for Operations {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Bytes> {
        if method != "operation.call" && input.len() > host::state::MAX_VALUE_BYTES {
            return Err(settings(host::settings::Error::LimitExceeded));
        }
        self.run(method, input)
    }
}
