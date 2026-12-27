//! One trusted host-owned worker connection. Never infer identity from a worker.
use super::*;
use host::interfaces::worker::CallId;
use std::io::{self, Read, Write};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    interface: Requirement,
    layer: bool,
    scoped: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    operation: String,
    input: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    pub(super) caller: String,
    pub(super) id: Option<CallId>,
}

struct Pipe(Peer);

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let bytes = self
            .0
            .invoke("worker.read", buf.len().to_string().as_bytes())
            .map_err(io::Error::other)?;
        let target = buf
            .get_mut(..bytes.len())
            .ok_or(io::ErrorKind::InvalidData)?;
        target.copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .invoke("worker.write", buf)
            .map_err(io::Error::other)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0
            .invoke("worker.flush", &[])
            .map_err(io::Error::other)?;
        Ok(())
    }
}

struct Transport {
    config: Config,
    descriptor: Descriptor,
    pipe: Pipe,
    failed: bool,
}

pub(super) fn open(config: Config, peer: Peer) -> Result<Box<dyn Endpoint>> {
    config.interface.validate().map_err(Error::invalid)?;
    let mut pipe = Pipe(peer);
    let descriptor = match (config.layer, config.scoped) {
        (false, false) => worker::read_descriptor(&mut pipe),
        (false, true) => worker::read_scoped_descriptor(&mut pipe),
        (true, false) => worker::read_layer_descriptor(&mut pipe),
        (true, true) => worker::read_scoped_layer_descriptor(&mut pipe),
    }?;
    let expected = &config.interface;
    if descriptor.id != expected.id
        || descriptor.major != expected.major
        || descriptor.minor < expected.min_minor
    {
        return Err(Error::failed(InterfaceError::IncompatibleVersion));
    }
    Ok(Box::new(Transport {
        config,
        descriptor,
        pipe,
        failed: false,
    }))
}

impl Transport {
    fn observe(&mut self, input: &[u8], reported: bool) -> Result<Vec<u8>> {
        use host::interfaces::capture_observer as observer;
        if self.failed
            || self.config.layer
            || self.config.scoped
            || self.descriptor.id != observer::INTERFACE
            || self.descriptor.major != observer::MAJOR
            || !self
                .descriptor
                .operations
                .iter()
                .any(|op| op == observer::OPERATION)
        {
            return Err(Error::failed(
                "expected a live unscoped capture observer channel",
            ));
        }
        let observation: observer::Observation = parse(input)?;
        if observation.source.connector == 0 {
            return Err(Error::invalid("invalid connector"));
        }
        let grant: Option<Grant> = callback(
            &self.pipe.0,
            "worker.authorize",
            &object!({"descriptor":self.descriptor,"operation":observer::OPERATION,"input":observation}),
        )?;
        if !grant.is_some_and(|g| g.caller == "vibeshine-core" && g.id.is_none()) {
            return Err(Error::failed(InterfaceError::Denied));
        }
        self.failed = true;
        let result = if reported {
            let ack = observer::exchange_reported(&mut self.pipe, &observation)?;
            let violation = ack.check().err().map(|e| e.to_string());
            json(object!({"result":ack.result,"decision":ack.decision,"violation":violation}))
        } else {
            json(observer::exchange(&mut self.pipe, &observation)?)
        };
        self.failed = false;
        result
    }
}

// Raw payloads can carry a domain-level failure as ordinary data. Match
// worker::validate_reply here. The typed caller must check its own effect.
fn validate(reply: &worker::Reply, raw: bool) -> std::result::Result<(), &'static str> {
    if raw && reply.result.is_ok() {
        reply.decision.validate()
    } else {
        reply.decision.check_result(reply.result.is_ok())
    }
}

impl Endpoint for Transport {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "observer.exchange" | "observer.exchange_reported" => {
                return self.observe(input, method == "observer.exchange_reported");
            }
            "worker.descriptor" => return json(&self.descriptor),
            "worker.exchange" | "worker.exchange_raw" => (),
            _ => return Err(Error::unsupported()),
        }
        if self.failed {
            return Err(Error::failed("discard the failed worker channel"));
        }
        let Request { operation, input } = parse(input)?;
        let raw = method == "worker.exchange_raw";
        let payload = if raw {
            raw::payload(input.clone())?
        } else {
            worker::encode(&input).map_err(Error::invalid)?
        };
        self.config
            .interface
            .validate_call(&operation, &payload)
            .map_err(Error::invalid)?;
        if !self.descriptor.operations.contains(&operation) {
            return Err(Error::invalid(InterfaceError::UnknownOperation));
        }
        let peer = self.pipe.0.clone();
        let mut args = object!({"descriptor":self.descriptor,"operation":operation,"input":input});
        if raw {
            args["raw"] = Value::Bool(true);
        }
        let grant: Option<Grant> = callback(&peer, "worker.authorize", &args)?;
        let Grant { caller, id } = grant.ok_or_else(|| Error::failed(InterfaceError::Denied))?;
        if caller.is_empty() || caller.len() > 128 || self.config.scoped != id.is_some() {
            return Err(Error::invalid("invalid host authorization"));
        }
        args["caller"] = object!(caller);
        args["id"] = object!(id);
        let request = worker::Invocation {
            caller,
            operation,
            payload,
        };
        self.failed = true;
        let reply = if self.config.layer {
            worker::layer::exchange_scoped(&mut self.pipe, request, id, |payload| {
                let value = if raw {
                    Value::String(payload)
                } else {
                    serde_json::from_str::<Value>(&payload)
                        .map_err(|_| InterfaceError::InvalidPayload)?
                };
                args["input"] = value;
                let reply: Reply<worker::Reply> = callback(&peer, "worker.forward", &args)
                    .map_err(|_| InterfaceError::Unavailable)?;
                let reply = reply?;
                validate(&reply, raw).map_err(|_| InterfaceError::ProviderFailed)?;
                if let Ok(value) = &reply.result {
                    if value.len() > host::interfaces::MAX_PAYLOAD {
                        return Err(InterfaceError::LimitExceeded);
                    }
                    if !raw {
                        serde_json::from_str::<Value>(value)
                            .map_err(|_| InterfaceError::InvalidPayload)?;
                    }
                }
                Ok(reply)
            })?
        } else {
            Ok(worker::exchange_scoped(&mut self.pipe, request, id)?)
        };
        if let Ok(r) = &reply {
            validate(r, raw).map_err(Error::failed)?;
            if !raw && let Ok(value) = &r.result {
                serde_json::from_str::<Value>(value)
                    .map_err(|_| Error::failed("invalid worker result"))?;
            }
        }
        self.failed = false;
        json(reply)
    }
}
