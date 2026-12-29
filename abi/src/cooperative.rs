//! One endpoint per owner-defined operation. The trusted peer routes each
//! request to an approved participant and validates returned application data.
use crate::common::*;
#[cfg(feature = "host-api")]
use host::cooperative::{Binding, Lease, Limits, Point};
use serde::Deserialize;
use serde_json::{Value, json as object};
use std::collections::BTreeMap;
#[cfg(not(feature = "host-api"))]
use streaming_client_sdk::cooperative::{Binding, Lease, Limits, Point};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    participants: Vec<Participant>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Participant {
    name: String,
    key: Option<String>,
    #[serde(default)]
    priority: i32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    key: String,
    value: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    min: i64,
    max: i64,
    preferred: Option<i64>,
}

struct Owner {
    hooks: Point<String, Value, Value>,
    leases: BTreeMap<String, Lease>,
}

fn key_valid(key: &str) -> bool {
    !key.is_empty() && key.len() <= 128 && !key.chars().any(char::is_control)
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let peer = peer.ok_or_else(|| Error::invalid("cooperative points require an owner"))?;
    let config: Config = parse(config)?;
    let mut owner = Owner {
        hooks: Point::default(),
        leases: BTreeMap::new(),
    };
    for p in config.participants {
        if owner.leases.contains_key(&p.name) || p.key.as_deref().is_some_and(|k| !key_valid(k)) {
            return Err(Error::invalid("duplicate participant or invalid scope"));
        }
        let mut binding = Binding::new(&p.name).priority(p.priority);
        if let Some(key) = p.key {
            binding = binding.only(key);
        }
        let target = peer.clone();
        let route = format!("cooperative.call.{}", p.name);
        let validator = format!("cooperative.accept.{}", p.name);
        let lease = owner
            .hooks
            .contribute(binding, move |key, value| {
                let input = json(object!({"key":key,"value":value})).ok()?;
                let reply = target.invoke(&route, &input).ok()?;
                // An empty reply abstains. Owner approval precedes propagation,
                // including when the next participant would see the edit.
                if reply.is_empty() || reply.len() > 65536 {
                    return None;
                }
                let candidate: Value = parse(&reply).ok()?;
                let check = json(object!({"key":key,"value":value,"candidate":candidate})).ok()?;
                matches!(target.invoke(&validator, &check).as_deref(), Ok([1])).then_some(candidate)
            })
            .map_err(Error::invalid)?;
        owner.leases.insert(p.name, lease);
    }
    Ok(Box::new(owner))
}
impl Endpoint for Owner {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "revoke" => {
                let name: String = parse(input)?;
                let lease = self
                    .leases
                    .get(&name)
                    .ok_or_else(|| Error::invalid("unknown participant"))?;
                lease.revoke();
                return json(());
            }
            "collect" | "transform" | "first" | "constrain" => {}
            _ => return Err(Error::unsupported()),
        }
        let Request { key, mut value } = parse(input)?;
        if !key_valid(&key) {
            return Err(Error::invalid("invalid scope"));
        }
        match method {
            "collect" => {
                json(
                    self.hooks
                        .fold(&key, &value, Vec::new(), |mut out, name, answer| {
                            out.push(object!({"name":name,"value":answer}));
                            out
                        }),
                )
            }
            "transform" => {
                self.hooks.apply(&key, &mut value, |_, _| true);
                json(value)
            }
            "first" => json(
                self.hooks
                    .first(&key, &value, |_| true)
                    .into_iter()
                    .collect::<Vec<_>>(),
            ),
            "constrain" => {
                let range: Range = serde_json::from_value(value.clone())?;
                let initial = Limits::new(range.min, range.max)
                    .ok_or_else(|| Error::invalid("inverted range"))?;
                let limits = self
                    .hooks
                    .fold(&key, &value, initial, |mut allowed, _, candidate| {
                        if let Ok(r) = serde_json::from_value::<Range>(candidate) {
                            allowed.include(Limits {
                                min: r.min,
                                max: r.max,
                                preferred: r.preferred,
                            });
                        }
                        allowed
                    });
                json(
                    object!({"min":limits.min,"max":limits.max,"value":limits.resolve(range.preferred.unwrap_or(range.max))}),
                )
            }
            _ => Err(Error::unsupported()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cooperative_peer_scopes_and_validates_every_edit() {
        let peer = Peer::new(|method, input| {
            let request: Value = parse(input)?;
            match method {
                "cooperative.call.a" => json(request["value"].as_i64().unwrap() + 2),
                "cooperative.call.b" => json(-1),
                "cooperative.call.c" => json(request["value"].as_i64().unwrap() * 3),
                "cooperative.accept.b" => Ok(vec![0]),
                "cooperative.accept.a" | "cooperative.accept.c" => Ok(vec![1]),
                _ => Err(Error::unsupported()),
            }
        });
        let mut endpoint = open(
            br#"{"participants":[{"name":"c"},{"name":"b"},{"name":"a","key":"track"}]}"#,
            Some(peer),
        )
        .unwrap();
        let req = br#"{"key":"track","value":1}"#;
        assert_eq!(endpoint.call("transform", req).unwrap(), b"9");
        assert_eq!(endpoint.call("first", req).unwrap(), b"[3]");
        assert_eq!(
            endpoint
                .call("transform", br#"{"key":"other","value":1}"#)
                .unwrap(),
            b"3"
        );
        endpoint.call("revoke", br#""a""#).unwrap();
        assert_eq!(
            endpoint.call("collect", req).unwrap(),
            br#"[{"name":"c","value":3}]"#
        );
    }
}

#[cfg(test)]
#[test]
fn conflicting_ranges_cannot_expand_the_owner_limits() {
    let peer = Peer::new(|method, _| match method {
        "cooperative.call.cap" => Ok(br#"{"min":20,"max":120,"preferred":90}"#.to_vec()),
        "cooperative.call.floor" => Ok(br#"{"min":81,"max":100}"#.to_vec()),
        "cooperative.accept.cap" | "cooperative.accept.floor" => Ok(vec![1]),
        _ => Err(Error::unsupported()),
    });
    let mut endpoint = open(
        br#"{"participants":[{"name":"cap"},{"name":"floor"}]}"#,
        Some(peer),
    )
    .unwrap();
    let reply = endpoint
        .call("constrain", br#"{"key":"gain","value":{"min":0,"max":80}}"#)
        .unwrap();
    assert_eq!(
        parse::<Value>(&reply).unwrap(),
        object!({"min":20,"max":80,"value":80})
    );
}
