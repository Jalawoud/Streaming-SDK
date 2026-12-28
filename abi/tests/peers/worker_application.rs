//! Isolated fixture for the signed applications in signed_encoder_cases.py.
//! The byte appended before packaging identifies the signed role, as in
//! host-plugins/tests/owner_interfaces.rs. No host directory is mounted.
use std::{fs::File, os::unix::fs::FileExt};
use streaming_host_sdk::{
    interfaces::{
        Method, capture_observer,
        worker::{Router, layer},
    },
    privileges::{EffectiveGrants, Level, Operation},
    state::{StateError, StateStore, worker::WorkerState},
};

const DOUBLE: Method<u32, u32> = Method::new("example.math", 1, 0, "double");

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let grants = EffectiveGrants::from_env()?.expect("signed deployment");
    assert_eq!(grants.level(), Level::User);
    let file = File::open("/worker")?;
    let mut role = [0];
    file.read_exact_at(&mut role, file.metadata()?.len() - 1)?;
    match role[0] {
        b'c' => WorkerState::run_with_context(|worker, _, decision| {
            // Standalone and session deployments have distinct approvals.
            assert_eq!(worker.get("probe"), Err(StateError::Unavailable));
            if !grants.operations().is_empty() {
                assert_eq!(grants.operations(), [Operation::method(DOUBLE)]);
                assert_eq!(DOUBLE.call(worker, &21)?, 42);
            }
            Ok::<_, streaming_host_sdk::interfaces::InterfaceError>(decision.fulfill(()))
        })?,
        b'p' => {
            assert!(grants.operations().is_empty());
            let mut router = Router::new(DOUBLE.interface, DOUBLE.major, 0);
            router.add(DOUBLE, |caller, input, decision| {
                assert!(caller == "builtin:stream" || caller.ends_with(":fixture.consumer"));
                Ok(decision.fulfill(input * 2))
            })?;
            router.publish()?;
        }
        b'l' => {
            assert!(grants.operations().is_empty());
            // Decorate only the host request. The signed consumer checks
            // that its own argument and identity survive a relay.
            layer::wrap_method(DOUBLE, 0, |caller, input, next, _, _| {
                if caller == "builtin:stream" {
                    next.call(input + 1)
                } else {
                    next.original()
                }
            })?;
        }
        b'o' => {
            assert_eq!(grants.operations().len(), 1);
            assert!(grants.allows("streaming.worker", 1, "observe"));
            let mut before = true;
            capture_observer::publish(move |observation, decision| {
                use capture_observer::{Event, Outcome};
                assert_eq!(observation.attempt, 9);
                assert_eq!(observation.source.connector, 7);
                assert_eq!(
                    observation.event,
                    if before {
                        Event::Before
                    } else {
                        Event::After(Outcome::NoFrame)
                    }
                );
                before = false;
                Ok(decision.fulfill(()))
            })?;
        }
        _ => return Err("unexpected signed fixture".into()),
    }
    Ok(())
}
