//! A single portable v1 library behind the signed session graph protocol.
#[cfg(any(target_os = "linux", windows))]
mod staged;

#[cfg(any(target_os = "linux", windows))]
mod worker {
    use super::staged;
    use std::{
        cell::RefCell,
        io::{self, Read},
        rc::Rc,
    };
    use streaming_host_sdk::{
        interfaces::{
            Descriptor, InterfaceError, MAX_PAYLOAD, Requirement, Services,
            worker::{self, Invocation},
        },
        logging::{FailureAction, Warning},
        outcome::Decision,
        privileges::{EffectiveGrants, WORKER_INTERFACE, WORKER_MAJOR},
        session::{SessionHooks, worker::MOONLIGHT},
        state::worker::private,
    };
    use streaming_portable_session::{
        Listener,
        bindings::{Completion, Error, Outcome, Reply, Request, Service, Status},
    };

    // A byte array can expand to four wire bytes per byte plus brackets.
    // Never require a legacy binary method to accept UTF-8 or JSON itself.
    const MAX_BYTES: usize = MAX_PAYLOAD / 4 - 1;
    struct Imports(EffectiveGrants);

    fn denied() -> Error {
        Error::new(
            Status::Denied,
            "The peer or operation is not approved",
            "No peer result was returned",
        )
    }

    impl Service for Imports {
        fn invoke(&self, request: Request<'_>, output: &mut [u8]) -> Reply<usize> {
            let major = u16::try_from(request.major).map_err(|_| denied())?;
            if !self
                .0
                .allows(request.interface_id, major, request.operation)
                || request.interface_id == WORKER_INTERFACE
                || request.data.len() > MAX_BYTES
            {
                return Err(denied());
            }
            let input = worker::encode(&request.data).map_err(|_| denied())?;
            let result = private()
                .map_err(|_| denied())?
                .invoke(
                    &Requirement::new(request.interface_id, major, 0),
                    request.operation,
                    &input,
                )
                .map_err(|error| match error {
                    InterfaceError::Denied => denied(),
                    _ => Error::new(
                        Status::Unavailable,
                        "The peer could not complete the request",
                        "No peer result was returned",
                    ),
                })?;
            let result: Vec<u8> = serde_json::from_str(&result).map_err(|_| denied())?;
            if result.len() > MAX_BYTES {
                return Err(denied());
            }
            let destination = output.get_mut(..result.len()).ok_or_else(|| {
                Error::new(
                    Status::Limit,
                    "The response did not fit",
                    "No truncated data was returned",
                )
            })?;
            destination.copy_from_slice(&result);
            Ok(Completion::fulfilled(result.len()))
        }
    }

    fn descriptor() -> Option<Descriptor> {
        let mut reader = io::stdin().lock();
        let mut size = [0; 4];
        reader.read_exact(&mut size).ok()?;
        let length = u32::from_le_bytes(size) as usize;
        if !(1..=8192).contains(&length) {
            return None;
        }
        let mut data = vec![0; length];
        reader.read_exact(&mut data).ok()?;
        let descriptor: Descriptor = serde_json::from_slice(&data).ok()?;
        descriptor.validate().ok()?;
        Some(descriptor)
    }

    pub fn run() -> Option<()> {
        let imports = Imports(staged::grants()?);
        let descriptor = descriptor()?;
        let host = staged::load()?;
        let capabilities = host.capabilities();
        for op in &descriptor.operations {
            let present = match op.as_str() {
                "prepare" => capabilities.prepare(),
                "event" => capabilities.event(),
                _ => capabilities.invoke(),
            };
            if !present {
                return None;
            }
        }
        let state = Rc::new(RefCell::new(Listener::new(host)));
        let interface = descriptor.id.clone();
        let major = u32::from(descriptor.major);
        worker::publish_with_context(descriptor, move |context| {
            let listener = state.clone();
            context.defer_cleanup(move || listener.borrow_mut().cleanup());
            Ok(move |call: Invocation, decision: &mut Decision| {
                let operation = call.operation.as_str();
                let grant = match operation {
                    "prepare" => "portable.prepare",
                    "event" => "portable.event",
                    _ => "portable.invoke",
                };
                if !imports.0.allows(WORKER_INTERFACE, WORKER_MAJOR, grant)
                    || (matches!(operation, "prepare" | "event") && call.caller != MOONLIGHT)
                {
                    return Err(InterfaceError::Denied);
                }
                let mut listener = state.borrow_mut();
                match operation {
                    "prepare" => {
                        let plan = listener
                            .prepare_with(&call.decode()?, Some(&imports), &context, decision)
                            .map_err(|_| InterfaceError::ProviderFailed)?;
                        worker::encode(&plan)
                    }
                    "event" => {
                        listener
                            .event_with(&call.decode()?, Some(&imports), &context, decision)
                            .map_err(|_| InterfaceError::ProviderFailed)?;
                        worker::encode(&())
                    }
                    _ => {
                        let input: Vec<u8> = call.decode()?;
                        if input.len() > MAX_BYTES {
                            return Err(InterfaceError::LimitExceeded);
                        }
                        let mut data = vec![0; MAX_BYTES];
                        let request = Request::new(&interface, major, operation, &input);
                        let response = listener
                            .host_mut()
                            .ok_or(InterfaceError::Unavailable)?
                            .invoke(request, &mut data)
                            .map_err(|_| InterfaceError::ProviderFailed)?;
                        data.truncate(response.value);
                        let payload = worker::encode(&data)?;
                        match response.outcome {
                            Outcome::Fulfilled => decision.fulfill(Ok(payload)),
                            changed => {
                                let action = if matches!(changed, Outcome::Fallback(_)) {
                                    FailureAction::UseFallback
                                } else {
                                    FailureAction::Degrade
                                };
                                *decision = Decision::explained(
                                    context.logger(),
                                    Warning::new(
                                        "Portable method reported a changed result",
                                        "The isolated provider adjusted its response",
                                        "The caller receives the bounded substitute",
                                    )
                                    .for_operation(operation, action),
                                );
                                Ok(payload)
                            }
                        }
                    }
                }
            })
        })
        .ok()
    }
}

fn main() -> std::process::ExitCode {
    #[cfg(any(target_os = "linux", windows))]
    if worker::run().is_some() {
        return std::process::ExitCode::SUCCESS;
    }
    std::process::ExitCode::FAILURE
}
