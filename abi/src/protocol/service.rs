//! Trusted local resources are separate from protocol workers. No route
//! authorization or verified caller identity is inferred from client data.
use super::*;
use client::{Fields, Invocation, Response, Service, ServiceError, ServiceGrant};
use host::interfaces::Requirement;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Registration {
    service: Descriptor,
    grants: Vec<ServiceGrant>,
    #[serde(default)]
    binary: bool,
    #[serde(default)]
    dynamic_availability: bool,
}

struct Resource {
    config: Registration,
    peer: Peer,
    logger: Logger,
}

pub(super) fn open(config: &[u8], peer: Peer) -> Result<Box<dyn Endpoint>> {
    let config: Registration = parse(config)?;
    config.service.validate().map_err(Error::invalid)?;
    let mut owners = BTreeSet::new();
    if config.grants.is_empty()
        || config.grants.iter().any(|grant| {
            let mut operations = BTreeSet::new();
            grant.owner.trim().is_empty()
                || !owners.insert(&grant.owner)
                || grant.operations.is_empty()
                || grant
                    .operations
                    .iter()
                    .any(|op| !config.service.operations.contains(op) || !operations.insert(op))
        })
    {
        return Err(Error::invalid("invalid or missing local service grant"));
    }
    Ok(Box::new(Resource {
        config,
        peer,
        logger: Logger::stderr("client.service"),
    }))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Call {
    interface: Requirement,
    caller: String,
    operation: String,
    #[serde(default)]
    body: Vec<u8>,
    #[serde(default)]
    parameters: Fields,
    #[serde(default)]
    fields: Fields,
    device_handle: String,
}

#[derive(Deserialize, Serialize)]
enum Failure {
    Invalid,
    Unavailable,
}
type Answer<T> = std::result::Result<T, ServiceError>;

impl Resource {
    fn perform<T: DeserializeOwned>(
        &self,
        method: &str,
        request: Invocation<'_>,
        log: &Logger,
        d: &mut Decision,
    ) -> Answer<T> {
        let input = serde_json::json!({
            "caller":request.caller, "operation":request.operation,
            "parameters":request.parameters, "fields":request.fields,
            "device_handle":request.device_handle, "body":request.body,
        });
        if let Ok(reply) =
            receive::<std::result::Result<T, Failure>>(&self.peer, method, input, log)
            && reply.decision.check_result(reply.result.is_ok()).is_ok()
        {
            record(log, &reply.decision);
            *d = reply.decision;
            return reply.result.map_err(|e| match e {
                Failure::Invalid => ServiceError::Invalid,
                Failure::Unavailable => ServiceError::Unavailable,
            });
        }
        *d = failed(log, method);
        Err(ServiceError::Unavailable)
    }
}

impl Service for Resource {
    fn descriptor(&self) -> Descriptor {
        self.config.service.clone()
    }
    fn available(&self, operation: &str) -> bool {
        !self.config.dynamic_availability
            || json(operation)
                .and_then(|input| self.peer.invoke("available", &input))
                .and_then(|bytes| parse(&bytes))
                .unwrap_or(false)
    }
    fn invoke(&self, r: Invocation<'_>, log: &Logger, d: &mut Decision) -> Answer<String> {
        self.perform("invoke", r, log, d)
    }
    fn respond(&self, r: Invocation<'_>, log: &Logger, d: &mut Decision) -> Answer<Response> {
        if self.config.binary {
            self.perform("respond", r, log, d)
        } else {
            self.invoke(r, log, d).map(Response::text)
        }
    }
}

fn encode<T: Serialize>(
    reply: Completion<Answer<T>>,
    len: impl Fn(&T) -> usize,
) -> Result<Vec<u8>> {
    if reply
        .result
        .as_ref()
        .is_ok_and(|v| len(v) > client::MAX_BODY)
    {
        return Err(Error::failed("local service response exceeds body limit"));
    }
    json(Completion {
        result: reply.result.map_err(|e| match e {
            ServiceError::Invalid => Failure::Invalid,
            ServiceError::Unavailable => Failure::Unavailable,
        }),
        decision: reply.decision,
    })
}

impl Endpoint for Resource {
    fn call(&mut self, method: &str, input: &[u8]) -> Result<Vec<u8>> {
        match method {
            "descriptor" => return json(self.descriptor()),
            "available" | "invoke" | "respond" => (),
            _ => return Err(Error::unsupported()),
        }
        let r: Call = parse(input)?;
        let desc = &self.config.service;
        if r.interface.id != desc.id
            || r.interface.major != desc.major
            || r.interface.min_minor > desc.minor
            || !self
                .config
                .grants
                .iter()
                .any(|g| g.owner == r.caller && g.operations.contains(&r.operation))
        {
            return Err(Error::invalid("local service call outside registration"));
        }
        if r.body.len() > client::MAX_BODY {
            return Err(Error::invalid("local service request exceeds body limit"));
        }
        let available = self.available(&r.operation);
        if method == "available" {
            return json(available);
        }
        if !available {
            return Err(Error::failed("local service unavailable"));
        }
        let request = Invocation {
            caller: &r.caller,
            operation: &r.operation,
            body: &r.body,
            parameters: &r.parameters,
            fields: &r.fields,
            device_handle: &r.device_handle,
        };
        if method == "invoke" {
            encode(
                Completion::run(|d| self.invoke(request, &self.logger, d)),
                String::len,
            )
        } else {
            encode(
                Completion::run(|d| self.respond(request, &self.logger, d)),
                |r| r.body.len(),
            )
        }
    }
}
