//! Ordered, synchronous callback stacks. The native continuation is always
//! consumed here and cannot escape to a plugin or be replayed.
use crate::common::*;
use host::{
    hooks::{Next, SendHooks},
    outcome::{Completion, Decision},
};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[cfg(test)]
mod tests;

type Stack = SendHooks<Vec<u8>, Reply>;
type Reply = Result<(Effect, Vec<u8>)>;

#[derive(Clone, Copy, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Effect {
    Data,
    Idle,
    Failed,
}

fn completion(bytes: &[u8], decision: &mut Decision) -> Reply {
    let split = bytes
        .iter()
        .position(|b| *b == b'\n')
        .ok_or_else(|| Error::failed("missing hooks completion header"))?;
    let header: Completion<Effect> = serde_json::from_slice(&bytes[..split])
        .map_err(|_| Error::failed("invalid hooks completion header"))?;
    let payload = &bytes[split + 1..];
    if header.result != Effect::Data && !payload.is_empty() {
        return Err(Error::failed("unexpected payload for empty hooks outcome"));
    }
    header
        .decision
        .check_result(header.result != Effect::Failed)
        .map_err(Error::failed)?;
    *decision = header.decision;
    Ok((header.result, payload.to_vec()))
}

fn observed((effect, bytes): &(Effect, Vec<u8>)) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 1);
    out.push(match effect {
        Effect::Data => 0,
        Effect::Idle => 1,
        Effect::Failed => 2,
    });
    out.extend_from_slice(bytes);
    out
}

fn around(
    peer: &Peer,
    enter: &str,
    leave: &str,
    input: Vec<u8>,
    next: Next<'_, Vec<u8>, Reply>,
    decision: &mut Decision,
) -> Reply {
    let request = peer.invoke(enter, &input)?;
    let forwarded = match request.as_slice() {
        [] => input,
        [0, data @ ..] => data.to_vec(),
        [1, header @ ..] => return completion(header, decision),
        _ => return Err(Error::failed("invalid hook continuation command")),
    };
    let inner = next.call(forwarded)?;
    let result = peer.invoke(leave, &observed(&inner))?;
    if result.is_empty() {
        Ok(inner)
    } else {
        completion(&result, decision)
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Group {
    handlers: Vec<Handler>,
    guard: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Handler {
    Before { name: String },
    After { name: String },
    Push { name: String },
    PushNamed { name: String, plugin: String },
}

#[derive(Default, Clone)]
struct Diagnostics(Arc<AtomicUsize>);
impl Diagnostics {
    fn lost(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
    fn observe(&self, peer: &Peer, name: &str, data: &[u8]) {
        if !matches!(peer.invoke(name, data), Ok(x) if x.is_empty()) {
            self.lost();
        }
    }
}

struct Hooks {
    peer: Peer,
    stack: Stack,
    gates: usize,
    diagnostics: Diagnostics,
}

fn name(value: &str) -> Result<()> {
    if !host::launch::identifier(value) {
        return Err(Error::invalid("invalid hook identifier"));
    }
    Ok(())
}
impl Hooks {
    fn guard(peer: &Peer, diagnostics: &Diagnostics, stack: &mut Stack, id: &str) -> Result<()> {
        name(id)?;
        let peer = peer.clone();
        let diagnostics = diagnostics.clone();
        let key = format!("hooks.guard.{id}");
        stack.guard(move || match peer.invoke(&key, &[]).as_deref() {
            Ok([1]) => true,
            Ok([0]) => false,
            _ => {
                diagnostics.lost();
                false
            }
        });
        Ok(())
    }

    fn append(&mut self, group: Group) -> Result<()> {
        // Dispatch and composed gates in the SDK are recursive. Bound both.
        if self.stack.len() + group.handlers.len() > 32 {
            return Err(Error::invalid("too many hooks"));
        }
        let mut stack = Stack::default();
        for h in group.handlers {
            let peer = self.peer.clone();
            let diagnostics = self.diagnostics.clone();
            match &h {
                Handler::Before { name: id } => {
                    name(id)?;
                    let key = format!("hooks.before.{id}");
                    stack.before(move |data| diagnostics.observe(&peer, &key, data));
                }
                Handler::After { name: id } => {
                    name(id)?;
                    let key = format!("hooks.after.{id}");
                    stack.after(move |reply| {
                        if let Ok(value) = reply {
                            diagnostics.observe(&peer, &key, &observed(value));
                        }
                    });
                }
                Handler::Push { name: id } | Handler::PushNamed { name: id, .. } => {
                    name(id)?;
                    let enter = format!("hooks.enter.{id}");
                    let leave = format!("hooks.leave.{id}");
                    let call =
                        move |input, next: Next<'_, Vec<u8>, Reply>, decision: &mut Decision| {
                            around(&peer, &enter, &leave, input, next, decision)
                        };
                    if let Handler::PushNamed { plugin, .. } = h {
                        name(&plugin)?;
                        stack.push_named(&plugin, call);
                    } else {
                        stack.push(call);
                    }
                }
            }
        }
        if let Some(id) = group.guard {
            Self::guard(&self.peer, &self.diagnostics, &mut stack, &id)?;
        }
        self.stack.append(stack);
        Ok(())
    }

    fn run(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let output = Completion::run(|decision| {
            self.stack.run(
                data.to_vec(),
                decision,
                |out| out.as_ref().ok().map(|(effect, _)| *effect),
                |input, status| completion(&self.peer.invoke("hooks.provider", &input)?, status),
            )
        });
        let (result, data) = output.result?;
        output
            .decision
            .check_result(result != Effect::Failed)
            .map_err(Error::failed)?;
        let mut encoded = json(Completion {
            result,
            decision: output.decision,
        })?;
        encoded.push(b'\n');
        encoded.extend_from_slice(&data);
        Ok(encoded)
    }
}

pub fn open(config: &[u8], peer: Option<Peer>) -> Result<Box<dyn Endpoint>> {
    let mut hooks = Hooks {
        peer: peer.ok_or_else(|| Error::invalid("hooks require a provider"))?,
        stack: Stack::default(),
        gates: 0,
        diagnostics: Diagnostics::default(),
    };
    hooks.append(parse(config)?)?;
    Ok(Box::new(hooks))
}
impl Endpoint for Hooks {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "run" => self.run(input),
            "append" => {
                self.append(parse(input)?)?;
                json(())
            }
            "guard" => {
                if self.gates >= 32 {
                    return Err(Error::invalid("too many guard predicates"));
                }
                Self::guard(
                    &self.peer,
                    &self.diagnostics,
                    &mut self.stack,
                    &parse::<String>(input)?,
                )?;
                self.gates += 1;
                json(())
            }
            "len" => json(self.stack.len()),
            "is_empty" => json(self.stack.is_empty()),
            "lost" => json(self.diagnostics.0.load(Ordering::Relaxed)),
            _ => Err(Error::unsupported()),
        }
    }
}
