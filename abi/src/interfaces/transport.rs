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
struct Grant {
    caller: String,
    id: Option<CallId>,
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

impl Endpoint for Transport {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "worker.descriptor" => return json(&self.descriptor),
            "worker.exchange" => (),
            _ => return Err(Error::unsupported()),
        }
        if self.failed {
            return Err(Error::failed("discard the failed worker channel"));
        }
        let Request { operation, input } = parse(input)?;
        let payload = worker::encode(&input).map_err(Error::invalid)?;
        self.config
            .interface
            .validate_call(&operation, &payload)
            .map_err(Error::invalid)?;
        if !self.descriptor.operations.contains(&operation) {
            return Err(Error::invalid(InterfaceError::UnknownOperation));
        }
        let peer = self.pipe.0.clone();
        let mut args = object!({"descriptor":self.descriptor,"operation":operation,"input":input});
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
                let value = serde_json::from_str::<Value>(&payload)
                    .map_err(|_| InterfaceError::InvalidPayload)?;
                args["input"] = value;
                let reply: Reply<worker::Reply> = callback(&peer, "worker.forward", &args)
                    .map_err(|_| InterfaceError::Unavailable)?;
                let reply = reply?;
                reply
                    .decision
                    .check_result(reply.result.is_ok())
                    .map_err(|_| InterfaceError::ProviderFailed)?;
                if let Ok(value) = &reply.result {
                    if value.len() > host::interfaces::MAX_PAYLOAD {
                        return Err(InterfaceError::LimitExceeded);
                    }
                    serde_json::from_str::<Value>(value)
                        .map_err(|_| InterfaceError::InvalidPayload)?;
                }
                Ok(reply)
            })?
        } else {
            Ok(worker::exchange_scoped(&mut self.pipe, request, id)?)
        };
        if let Ok(r) = &reply {
            r.decision
                .check_result(r.result.is_ok())
                .map_err(Error::failed)?;
            if let Ok(value) = &r.result {
                serde_json::from_str::<Value>(value)
                    .map_err(|_| Error::failed("invalid worker result"))?;
            }
        }
        self.failed = false;
        json(reply)
    }
}
