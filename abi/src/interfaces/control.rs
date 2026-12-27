//! Local contract checks and host-owned in-process service dispatch.
use super::*;
use host::interfaces::{
    extensions::{Answer, HOOKS, MAJOR},
    worker::CallId,
};
use host::lifecycle::ProviderScope;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Method {
    name: String,
    interface: Requirement,
    operation: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Dispatch {
    descriptor: Descriptor,
    operation: String,
    input: Value,
}

pub(super) fn local(peer: Option<&Peer>, method: &str, input: &[u8]) -> Result<Vec<u8>> {
    let peer = || peer.ok_or_else(|| Error::invalid("missing callback"));
    match method {
        "worker.encode" => json(worker::encode(&parse::<Value>(input)?).map_err(Error::invalid)?),
        "worker.decode" => {
            let invocation: worker::Invocation = parse(input)?;
            if invocation.payload.len() > host::interfaces::MAX_PAYLOAD {
                return Err(Error::invalid(InterfaceError::LimitExceeded));
            }
            json(invocation.decode::<Value>().map_err(Error::invalid)?)
        }
        "error.reason" => json(parse::<InterfaceError>(input)?.reason()),
        "requirement.validate" => {
            let req: Requirement = parse(input)?;
            let validated = Requirement::new(&req.id, req.major, req.min_minor);
            validated.validate().map_err(Error::invalid)?;
            json(validated)
        }
        "method.validate" => {
            let call: Call = parse(input)?;
            let r = call.interface;
            let op = MethodRef::<Value, Value>::new(&r.id, r.major, r.min_minor, &call.operation);
            op.requirement()
                .validate_call(
                    op.operation,
                    &worker::encode(&call.input).map_err(Error::invalid)?,
                )
                .map_err(Error::invalid)?;
            json(op.requirement())
        }
        "hook.method" => {
            let Method {
                name,
                interface: r,
                operation,
            } = parse(input)?;
            let hook = HookRef::<Value, Value>::new(&name);
            Requirement::new(HOOKS, MAJOR, 0)
                .validate_call(hook.name(), "")
                .map_err(Error::invalid)?;
            let op = hook.method(&r.id, r.major, r.min_minor, &operation);
            op.requirement()
                .validate_call(op.operation, "")
                .map_err(Error::invalid)?;
            json(object!({"interface":op.requirement(),"operation":op.operation}))
        }
        "hook.value" => {
            let answer: Answer<Value> = parse(input)?;
            Requirement::new(&answer.interface, answer.major, 0)
                .validate_call(&answer.operation, "")
                .map_err(Error::invalid)?;
            json(match answer.value() {
                Some(value) => object!({"present":true,"value":value}),
                None => object!({"present":false}),
            })
        }
        "scope.current" => json(CallId::current()),
        "scope.run" => {
            let id = CallId::new(parse(input)?);
            if CallId::current().is_some_and(|current| current != id) {
                return Err(Error::failed("cannot change the active invocation"));
            }
            id.run(|| peer()?.invoke("scope.run", b"null"))
        }
        "provider.dispatch" | "provider.dispatch_exact" => {
            let peer = peer()?;
            let Dispatch {
                descriptor,
                operation,
                input,
            } = parse(input)?;
            descriptor.validate().map_err(Error::invalid)?;
            if !descriptor.operations.contains(&operation) {
                return Err(Error::invalid(InterfaceError::UnknownOperation));
            }
            let exact = method == "provider.dispatch_exact";
            let payload = if exact {
                raw::payload(input.clone())?
            } else {
                worker::encode(&input).map_err(Error::invalid)?
            };
            let mut routes = router(&descriptor, peer)?;
            let mut args =
                object!({"descriptor":routes.descriptor(),"operation":operation,"input":input});
            if exact {
                args["raw"] = Value::Bool(true);
            }
            let grant: Option<transport::Grant> = callback(peer, "worker.authorize", &args)?;
            let grant = grant.ok_or_else(|| Error::failed(InterfaceError::Denied))?;
            if grant.caller.is_empty() || grant.caller.len() > 128 || grant.id.is_some() {
                return Err(Error::invalid("invalid local authorization"));
            }
            let scope = ProviderScope::new(host::logging::worker::logger());
            scope.started();
            let invocation = worker::Invocation {
                caller: grant.caller,
                operation,
                payload,
            };
            if exact {
                return json(Completion::run(|decision| {
                    routes.dispatch(invocation, decision, &scope.context())
                }));
            }
            let result = routes.dispatch_reported(invocation, &scope.context());
            json(result)
        }
        _ => Err(Error::unsupported()),
    }
}
