//! Trusted host adapters. Callback selection narrows the primary activation.
use super::*;
use host::{
    hooks::Hooks,
    interfaces::Requirement,
    lifecycle::{ProviderContext, ProviderScope},
    logging::Logger,
    outcome::{Completion, Decision as Outcome},
    session::{SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    settings::PeerEdits,
    stream::ProviderResult,
};
use security_sdk::{
    Caller, Lease, Level, SettingsTarget,
    callbacks::{Callback, Callbacks},
    session::{Play, Scope, Subject},
};
use serde::de::DeserializeOwned;
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    owner: String,
    minimum: Level,
    edits: PeerEdits,
}
impl Target {
    fn as_target(&self) -> SettingsTarget<'_> {
        SettingsTarget {
            owner: &self.owner,
            minimum: self.minimum,
            edits: self.edits,
        }
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    owner: String,
    routes: Vec<Operation>,
    interface: Requirement,
    operation: Option<String>,
    target: Option<Target>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    target: host::client::Target,
    action: host::client::Action,
    frame_observer: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Narrow {
    scope: Scope,
    stream: StreamInfo,
    client: Option<String>,
    seat: Option<String>,
    slots: u16,
}

pub(super) fn stateless(method: &str, input: &[u8]) -> Result<Vec<u8>> {
    match method {
        "settings.access" => {
            let t: Target = parse(input)?;
            json(t.as_target().access().map(|a| match a {
                Access::Admin => "admin",
                Access::Ordinary => "ordinary",
                Access::RootOnly => "root_only",
                Access::UserOnly => "user_only",
            }))
        }
        "client.permits_action" => {
            let a: Action = parse(input)?;
            json(security_sdk::client::permits_action(
                &a.target,
                &a.action,
                a.frame_observer,
            ))
        }
        "session.narrow" => {
            let n: Narrow = parse(input)?;
            let subject = Subject {
                client: n.client,
                seat: n.seat,
            };
            json(n.scope.narrow(
                Play {
                    stream: &n.stream,
                    subject: &subject,
                },
                n.slots,
            ))
        }
        _ => Err(Error::unsupported()),
    }
}

struct Listener(Peer);
impl Listener {
    fn invoke<T: DeserializeOwned>(
        &self,
        name: &str,
        input: impl serde::Serialize,
        decision: &mut Outcome,
    ) -> ProviderResult<T> {
        let reply: Completion<std::result::Result<T, ()>> =
            parse(&self.0.invoke(name, &json(input)?)?)?;
        reply.decision.check_result(reply.result.is_ok())?;
        *decision = reply.decision;
        reply.result.map_err(|_| "session callback failed".into())
    }
}
impl SessionHooks for Listener {
    fn prepare(
        &mut self,
        info: &StreamInfo,
        _: &ProviderContext,
        d: &mut Outcome,
    ) -> ProviderResult<StreamPlan> {
        self.invoke("security.prepare", info, d)
    }
    fn event(
        &mut self,
        event: &SessionEvent,
        _: &ProviderContext,
        d: &mut Outcome,
    ) -> ProviderResult<()> {
        self.invoke("security.event", event, d)
    }
}

pub(super) const POINTS: [(&str, Callback); 11] = [
    ("client.capability", Callback::Capability),
    ("client.device_status", Callback::DeviceStatus),
    ("client.desktop", Callback::Desktop),
    ("session.prepare", Callback::Prepare),
    ("session.event", Callback::Event),
    ("stream.application", Callback::Application),
    ("stream.capture", Callback::Capture),
    ("stream.encoder", Callback::Encoder),
    ("stream.audio", Callback::Audio),
    ("stream.input", Callback::Input),
    ("stream.feedback", Callback::Feedback),
];
fn point(name: &str) -> Result<Callback> {
    POINTS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|p| p.1)
        .ok_or_else(|| Error::invalid("unknown callback"))
}
#[derive(Default)]
pub(super) struct Guards {
    callbacks: Option<Callbacks>,
    leases: Vec<Lease>,
    groups: BTreeMap<String, Hooks<Vec<u8>, Result<Vec<u8>>>>,
}
impl Guards {
    pub(super) fn revoke(&self) {
        if let Some(c) = &self.callbacks {
            c.revoke();
        }
    }
    fn callbacks(&mut self, live: &Mediator) -> Result<Callbacks> {
        if self.callbacks.is_none() {
            let approved: Vec<_> = POINTS
                .iter()
                .filter(|(name, _)| {
                    live.grants().operations().iter().any(|o| {
                        o.interface == "streaming.callback" && o.major == 1 && o.operation == *name
                    })
                })
                .map(|p| p.1)
                .collect();
            self.callbacks =
                Some(Callbacks::new(&live.binding().owner, &approved).map_err(Error::invalid)?);
        }
        let c = self.callbacks.as_ref().unwrap().clone();
        if !live.active() {
            c.revoke();
        }
        Ok(c)
    }
    pub(super) fn call(
        &mut self,
        method: &str,
        input: &[u8],
        live: &Mediator,
        peer: Option<&Peer>,
    ) -> Result<Vec<u8>> {
        let require_peer = || {
            peer.cloned()
                .ok_or_else(|| Error::invalid("missing callback"))
        };
        match method {
            "permits_service" | "permits_edit" => {
                let r: Route = parse(input)?;
                for op in &r.routes {
                    Requirement::new(&op.interface, op.major, 0)
                        .validate_call(&op.operation, "")
                        .map_err(Error::invalid)?;
                }
                let caller = Caller::Reviewed(live);
                if method == "permits_service" {
                    if r.target.is_some() {
                        return Err(Error::invalid("use permits_edit for settings"));
                    }
                    return json(caller.permits_service(
                        &r.owner,
                        &r.routes,
                        &r.interface,
                        r.operation.as_deref(),
                    ));
                }
                let op = r
                    .operation
                    .ok_or_else(|| Error::invalid("missing operation"))?;
                let target = r.target.ok_or_else(|| Error::invalid("missing target"))?;
                json(caller.permits_edit(
                    &r.owner,
                    &r.routes,
                    &r.interface,
                    &op,
                    target.as_target(),
                ))
            }
            "lease" => {
                let Check {
                    scope,
                    operation: o,
                } = parse(input)?;
                let Some(lease) = live.lease(&scope, &o.interface, o.major, &o.operation) else {
                    return json(Value::Null);
                };
                self.leases.push(lease);
                json(self.leases.len() - 1)
            }
            "lease.active" => {
                let index: usize = parse(input)?;
                json(
                    self.leases
                        .get(index)
                        .ok_or_else(|| Error::invalid("unknown lease"))?
                        .active(),
                )
            }
            "callbacks.revoke" => {
                self.callbacks(live)?.revoke();
                json(true)
            }
            "callbacks.permits" => json(self.callbacks(live)?.permits(point(parse(input)?)?)),
            "callbacks.append" => {
                let name: String = parse(input)?;
                let callback = point(&name)?;
                let peer = require_peer()?;
                let target = format!("security.hook.{name}");
                let mut group = Hooks::<Vec<u8>, Result<Vec<u8>>>::default();
                group.push(move |data, next, _| {
                    let bytes = peer.invoke(&target, &data)?;
                    next.call(bytes)
                });
                let c = self.callbacks(live)?;
                let stack = self.groups.entry(name).or_default();
                let allowed = c.permits(callback);
                c.append(callback, stack, group);
                json(allowed)
            }
            "callbacks.run" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Run {
                    point: String,
                    data: Vec<u8>,
                }
                let run: Run = parse(input)?;
                point(&run.point)?;
                self.callbacks(live)?;
                let stack = self
                    .groups
                    .get_mut(&run.point)
                    .ok_or_else(|| Error::invalid("missing callback group"))?;
                let result = stack.run(
                    run.data,
                    &mut Outcome::default(),
                    |r| r.is_ok(),
                    |data, d| d.fulfill(Ok(data)),
                )?;
                json(result)
            }
            "callbacks.prepare" | "callbacks.event" => {
                let mut hooks = self.callbacks(live)?.session(Listener(require_peer()?));
                let mut scope = ProviderScope::new(Logger::stderr("streaming.security"));
                scope.started();
                let context = scope.context();
                let mut decision = Outcome::default();
                let result = if method == "callbacks.prepare" {
                    hooks
                        .prepare(&parse(input)?, &context, &mut decision)
                        .map(|p| json!(p))
                } else {
                    hooks
                        .event(&parse(input)?, &context, &mut decision)
                        .map(|_| Value::Null)
                };
                let cleanup = hooks.cleanup();
                scope.finish();
                cleanup.map_err(|e| Error::failed(e.reason()))?;
                decision
                    .check_result(result.is_ok())
                    .map_err(Error::failed)?;
                json(Completion {
                    decision,
                    result: result.map_err(|_| ()),
                })
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[test]
fn callback_lease_does_not_outlive_review() {
    let op = json!({"interface":"streaming.callback","major":1,"operation":"stream.input"});
    let mut e = open(
        &json(json!({"rules":[{"operation":op,"access":"ordinary"}]})).unwrap(),
        Some(Peer::new(|_, _| Ok(vec![9]))),
    )
    .unwrap();
    use super::tests::request;
    let e = e.as_mut();
    request(e,"activate",json!({"owner":"example.user","scope":"seat","revision":3,"request":{"required":[op]},"approved":[op]})).unwrap();
    assert_eq!(
        request(e, "lease", json!({"scope":"seat","operation":op})).unwrap(),
        0
    );
    assert_eq!(
        request(e, "callbacks.append", json!("stream.input")).unwrap(),
        true
    );
    let args = json!({"point":"stream.input","data":[1]});
    assert_eq!(
        request(e, "callbacks.run", args.clone()).unwrap(),
        json!([9])
    );
    request(e, "revoke", Value::Null).unwrap();
    assert_eq!(request(e, "lease.active", json!(0)).unwrap(), false);
    assert_eq!(request(e, "callbacks.run", args).unwrap(), json!([1]));
}

#[test]
fn field_and_session_scope_are_host_bound() {
    use super::tests::request;
    let op = json!({"interface":"example.provider","major":1,"operation":"streaming.settings.set.volume"});
    let mut endpoint = open(
        &json(json!({"rules":[{"operation":op,"access":"ordinary"}]})).unwrap(),
        None,
    )
    .unwrap();
    let e = endpoint.as_mut();
    request(e,"activate",json!({"owner":"example.user","scope":"seat","revision":3,"request":{"required":[op]},"approved":[op]})).unwrap();
    let mut route = json!({"owner":"example.user","routes":[op],"interface":{"id":"example.provider","major":1,"min_minor":0},"operation":op["operation"],"target":{"owner":"example.provider","minimum":"user","edits":"allow"}});
    assert_eq!(request(e, "permits_edit", route.clone()).unwrap(), true);
    route["target"]["edits"] = json!("admin_only");
    assert_eq!(request(e, "permits_edit", route).unwrap(), false);
    let mut n = json!({"stream":{"session_id":1,"generation":1,"resuming":false,"app_id":42,"width":1280,"height":720,"fps":60,"bitrate_bps":1000000,"codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":true,"audio_duration_ms":5,"controller":true,"haptics_pcm":false},"scope":{"seats":["A"],"gamepad_slots":3},"slots":6,"seat":"A"});
    assert_eq!(request(e, "session.narrow", n.clone()).unwrap(), 2);
    n["seat"] = json!("B");
    assert_eq!(request(e, "session.narrow", n).unwrap(), Value::Null);
}
