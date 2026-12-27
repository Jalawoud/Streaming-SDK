//! In-memory example provider. One sandbox serves exactly one host session.
extern crate streaming_abi as _;

use example_display_client::{DisplayHandle, DisplayMode, ID, MAJOR};
use std::collections::BTreeMap;
use streaming_sdk::Result;
use streaming_sdk::interfaces::{
    Decision, Descriptor, FailureAction, InterfaceError, Invocation, ProviderReply, Warning,
    encode, publish,
};

fn main() -> Result<()> {
    let interface = Descriptor {
        id: ID.into(),
        major: MAJOR,
        minor: 1,
        client_crate: Some("example-display-client".into()),
        operations: ["create", "resize", "release"].map(String::from).into(),
    };
    publish(interface, display_handler()).inspect_err(|error| {
        let _ = Warning {
            operation: "display.serve",
            warning: "Could not serve the virtual display interface",
            reason: &format!("The provider channel failed (SDK status {})", error.code),
            outcome: "This provider will no longer handle display requests.",
            action: FailureAction::FailOperation,
            audit_id: None,
        }
        .record();
    })
}

fn display_handler() -> impl FnMut(Invocation) -> Result<ProviderReply> {
    let mut displays = BTreeMap::<u64, (String, DisplayMode)>::new();
    let mut next_id = 0u64;
    move |request| {
        let (operation, warning, outcome) = match request.operation.as_str() {
            "create" => (
                "display.create",
                "Could not start a virtual display",
                "This request will not provide a virtual screen.",
            ),
            "resize" => (
                "display.resize",
                "Could not resize the virtual display",
                "The requested display mode will not be applied.",
            ),
            "release" => (
                "display.release",
                "Could not release the virtual display",
                "This request will not release a display.",
            ),
            _ => (
                "display.dispatch",
                "Could not run the requested display operation",
                "The display configuration will stay the same.",
            ),
        };
        let failure = |reason: &str, result: streaming_sdk::interfaces::Reply<String>| {
            let decision = Warning {
                operation,
                warning,
                reason,
                outcome,
                action: FailureAction::FailOperation,
                audit_id: None,
            }
            .decision()?;
            Ok(ProviderReply {
                observed_success: result.is_ok().then_some(false),
                result,
                decision,
            })
        };
        let invalid_payload = || {
            failure(
                "request payload does not match the operation's contract",
                Err(InterfaceError::InvalidPayload),
            )
        };
        let not_owned = || {
            failure(
                "caller has no active display with that handle",
                encode(&false),
            )
        };
        let invalid_mode = "display width and height must both be positive";
        let result = match request.operation.as_str() {
            "create" => {
                let Ok(mode) = request.decode::<DisplayMode>() else {
                    return invalid_payload();
                };
                if mode.width == 0 || mode.height == 0 {
                    return failure(invalid_mode, Err(InterfaceError::ProviderFailed));
                }
                if displays.len() >= 64 {
                    return failure(
                        "session already has 64 active displays",
                        Err(InterfaceError::ProviderFailed),
                    );
                }
                let Some(id) = next_id.checked_add(1) else {
                    return failure(
                        "session has exhausted its display handle IDs",
                        Err(InterfaceError::ProviderFailed),
                    );
                };
                next_id = id;
                displays.insert(id, (request.caller, mode));
                encode(&DisplayHandle(id))
            }
            "release" => {
                let Ok(handle) = request.decode::<DisplayHandle>() else {
                    return invalid_payload();
                };
                if !displays
                    .get(&handle.0)
                    .is_some_and(|(owner, _)| owner == &request.caller)
                {
                    return not_owned();
                }
                displays.remove(&handle.0);
                encode(&true)
            }
            "resize" => {
                let Ok((handle, mode)) = request.decode::<(DisplayHandle, DisplayMode)>() else {
                    return invalid_payload();
                };
                if mode.width == 0 || mode.height == 0 {
                    return failure(invalid_mode, encode(&false));
                }
                let Some((_, current)) = displays
                    .get_mut(&handle.0)
                    .filter(|(owner, _)| owner == &request.caller)
                else {
                    return not_owned();
                };
                *current = mode;
                encode(&true)
            }
            _ => {
                return failure(
                    "display provider does not implement the requested operation",
                    Err(InterfaceError::UnknownOperation),
                );
            }
        };
        if result.is_err() {
            return failure("The provider could not encode its reply", result);
        }
        Ok(ProviderReply {
            result,
            decision: Decision::fulfilled()?,
            observed_success: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handle_stays_with_its_caller_and_session() {
        let request = |caller: &str, operation: &str, payload: &str| Invocation {
            caller: caller.into(),
            operation: operation.into(),
            payload: payload.into(),
        };
        let mut session = display_handler();
        let handle = session(request("alice", "create", r#"{"width":1280,"height":720}"#))
            .unwrap()
            .result
            .unwrap();
        let refused = |reply: ProviderReply| {
            assert_eq!(reply.result.unwrap(), "false");
            assert_eq!(reply.observed_success, Some(false));
            reply.decision.check_result(false).unwrap();
            let warning = reply.decision.explanation().unwrap();
            assert_eq!(warning["operation"], "display.release");
            assert_eq!(
                warning["reason"],
                "caller has no active display with that handle"
            );
            assert_eq!(warning["action"], "FailOperation");
        };
        refused(session(request("bob", "release", &handle)).unwrap());
        refused(display_handler()(request("alice", "release", &handle)).unwrap());
        let released = session(request("alice", "release", &handle)).unwrap();
        assert_eq!(released.result.unwrap(), "true");
        released.decision.check_result(true).unwrap();
        refused(session(request("alice", "release", &handle)).unwrap());
    }
}
