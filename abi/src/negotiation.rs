//! Trusted viewer protocol selection, route resolution and per-offer bindings.
//! Only the caller performs I/O, verifies the peer and grants a route scope.
use crate::common::*;
use roxmltree::Document;
use serde::Deserialize;
use serde_json::{Value, json as object};
use std::path::PathBuf;
use streaming_client_plugins::{
    Manager, Paths,
    client_protocol::{Invocation, Protocol},
    manifest::Setting,
    negotiation::{Answer, Plan},
    routes::{Call, Scope},
};

#[cfg(test)]
mod tests;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    manager: Option<Profile>,
    declaration: Option<Value>,
    #[serde(default)]
    settings: Vec<Setting>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    id: String,
    version: String,
    private_data: Option<PathBuf>,
    bundled_plugins: Option<PathBuf>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Offer {
    sdp: String,
    #[serde(default)]
    reserved: Vec<u16>,
    #[serde(default)]
    pyro: bool,
    server_xml: Option<String>,
    hook: Option<String>,
}

struct Selection {
    protocol: Protocol,
    invocation: Value,
    answer: Answer,
}

pub fn open(config: &[u8], _: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let Config {
        manager,
        declaration,
        settings,
    } = parse(config)?;
    let protocol = match (manager, declaration) {
        (Some(p), None) if settings.is_empty() => {
            let manager = Manager::new(
                &p.id,
                &p.version,
                Paths {
                    private_data: p.private_data,
                    bundled_plugins: p.bundled_plugins,
                },
            )
            .map_err(Error::failed)?;
            Protocol::select(&mut manager.preferences()).map_err(Error::failed)?
        }
        (None, Some(d)) => {
            Protocol::from_declaration(&json(d)?, &settings).map_err(Error::invalid)?
        }
        (None, None) if settings.is_empty() => Protocol::default(),
        _ => return Err(Error::invalid("choose one protocol source")),
    };
    Ok(Box::new(Selection {
        protocol,
        invocation: object!({}),
        answer: Answer::default(),
    }))
}

fn document(xml: &str) -> Result<Document<'_>> {
    Document::parse(xml).map_err(|_| Error::invalid("malformed protocol XML"))
}

fn projected(value: Option<Vec<u8>>) -> Vec<u8> {
    value.unwrap_or_else(|| b"null".to_vec())
}

fn describe(p: &Plan) -> Value {
    object!({"samples":p.samples,"units":p.units,"max_h264_level":p.max_h264_level,
        "poll_us":p.poll_interval().as_micros() as u64,
        "requires_transport":p.requires_transport(),"needs_worker":p.needs_worker()})
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Paired => "paired",
        Scope::Connected => "connected",
        Scope::Prepare => "prepare",
        Scope::Release => "release",
    }
}

fn request(p: &Protocol, call: &Call, scope: Scope) -> Result<Vec<u8>> {
    let r = call.request(p, scope).map_err(Error::invalid)?;
    json(
        object!({"operation":call.operation(),"path":r.path,"method":r.method,"query":r.query,
        "headers":r.headers,"body":r.body,"stream":r.stream,"http_port_offset":r.http_port_offset,
        "requires":r.requires,"timeout_secs":r.timeout_secs,"response_headers":r.response_headers,
        "conditional":r.conditional,"length":r.length,"max_reply":r.max_reply}),
    )
}

impl Selection {
    fn negotiate(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        // An invalid replacement offer must not leave stale message grants.
        self.answer = Answer::default();
        let offer: Offer = parse(input)?;
        let protocol = &self.protocol;
        let server = match offer.server_xml.as_deref() {
            Some(xml) => parse(&projected(
                protocol.server_fields(document(xml)?.root_element()),
            ))?,
            None => Value::Null,
        };
        let share = offer.hook.as_deref().map(|hook| protocol.share(hook));
        let plan = share
            .as_ref()
            .map_or_else(|| protocol.transport(), |s| &s.plan);
        let a = plan.negotiate(&offer.sdp, &offer.reserved, offer.pyro, &server);
        let messages: Vec<_> = a
            .messages
            .iter()
            .map(|m| {
                object!({
                    "key": m.key(), "id": m.id, "send": m.send, "receive": m.receive,
                    "reliable": m.reliable, "unsequenced": m.unsequenced,
                    "group": m.group, "recheck": m.recheck
                })
            })
            .collect();
        let result = json(object!({"flags":a.flags,"fields":a.fields,"messages":messages}))?;
        self.answer = a;
        Ok(result)
    }
}

impl Endpoint for Selection {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        let p = &mut self.protocol;
        match method {
            "bind" => {
                // Validate the original document first. Decoding via Value can
                // collapse duplicate lifecycle operations before SDK validation.
                let invocation: Invocation = parse(input)?;
                let value: Value = parse(input)?;
                p.bind(invocation).map_err(Error::invalid)?;
                self.invocation = value;
                self.answer = Answer::default();
                json(())
            }
            "invocation" => json(&self.invocation),
            "check_prepare" => json(p.check_prepare()),
            "mode_rate" => {
                let fps: i32 = parse(input)?;
                if !(1..=u32::MAX / 1000).contains(&(fps as u32)) {
                    return Err(Error::invalid("invalid frame rate"));
                }
                json(p.mode_rate(fps).map_err(Error::invalid)?)
            }
            "transport" => json(describe(p.transport())),
            "share" => {
                let s = p.share(&parse::<String>(input)?);
                json(object!({"owners":s.owners,"reviews":s.reviews,"plan":describe(&s.plan)}))
            }
            "negotiate" => self.negotiate(input),
            "message.accepts" | "message.belongs" => {
                let (key, n): (u32, usize) = parse(input)?;
                let msg = self
                    .answer
                    .messages
                    .iter()
                    .find(|m| m.key() == key)
                    .ok_or_else(|| Error::invalid("unknown negotiated message"))?;
                json(if method == "message.accepts" {
                    msg.accepts(n)
                } else {
                    msg.belongs(u16::try_from(n).map_err(Error::invalid)?)
                })
            }
            "announce" => {
                let fields = p.announce();
                let values = fields
                    .iter()
                    .map(|a| Ok((a.key().map_err(Error::failed)?, a.value())))
                    .collect::<Result<Vec<_>>>()?;
                json(values)
            }
            "routes" => json(
                p.routes()
                    .iter()
                    .map(|r| (&r.operation, scope_name(r.scope)))
                    .collect::<Vec<_>>(),
            ),
            "request" => {
                let (scope, call): (Scope, Call) = parse(input)?;
                request(p, &call, scope)
            }
            "prepare" | "release" => {
                let (scope, call) = if method == "prepare" {
                    (Scope::Prepare, &p.invocation().prepare)
                } else {
                    (Scope::Release, &p.invocation().release)
                };
                if let Some(c) = call {
                    request(p, c, scope)
                } else {
                    json(())
                }
            }
            "verify_selection" => {
                let (resume, library) = parse(input)?;
                p.verify_selection(resume, library)
                    .map_err(Error::invalid)?;
                json(())
            }
            "list_query" | "app_identity" | "select_app" | "details" | "server_fields"
            | "check_current_run" => {
                let xml: String = parse(input)?;
                let doc = document(&xml)?;
                let root = doc.root_element();
                match method {
                    "list_query" => json(p.list_query(root)),
                    "app_identity" => json(p.app_identity(root)),
                    "select_app" => {
                        p.select_app(p.app_identity(root)).map_err(Error::invalid)?;
                        json(())
                    }
                    "details" => Ok(projected(p.details(root))),
                    "server_fields" => Ok(projected(p.server_fields(root))),
                    _ => {
                        p.check_current_run(root).map_err(Error::invalid)?;
                        json(())
                    }
                }
            }
            "public_values" => {
                let (xml, key): (String, String) = parse(input)?;
                json(p.public_values(document(&xml)?.root_element(), &key))
            }
            "run_selection" | "select_run" => {
                let (xml, host, app): (String, String, u32) = parse(input)?;
                let doc = document(&xml)?;
                if method == "run_selection" {
                    json(p.run_selection(doc.root_element(), &host, app))
                } else {
                    p.select_run(doc.root_element(), &host, app)
                        .map_err(Error::invalid)?;
                    json(())
                }
            }
            "cancel_query" => {
                let (xml, app): (String, u32) = parse(input)?;
                json(
                    p.cancel_query(document(&xml)?.root_element(), app)
                        .map_err(Error::invalid)?,
                )
            }
            "start_query" | "checked_start" | "completed" => {
                let (xml, resume): (String, bool) = parse(input)?;
                let doc = document(&xml)?;
                let root = doc.root_element();
                match method {
                    "start_query" => json(p.start_query(root, resume)),
                    "checked_start" => json(p.checked_start(root, resume).map_err(Error::invalid)?),
                    _ => Ok(projected(
                        p.completed(root, resume).map_err(Error::invalid)?,
                    )),
                }
            }
            _ => Err(Error::unsupported()),
        }
    }
}
