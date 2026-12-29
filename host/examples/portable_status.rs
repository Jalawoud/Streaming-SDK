//! Independently signed session listener. It records only its own connection
//! count and optional peer status bytes, never a session or device identity.
#[cfg(any(target_os = "linux", windows))]
fn main() -> std::io::Result<()> {
    use streaming_host_sdk::{
        interfaces::{Requirement, call},
        lifecycle::ProviderContext,
        logging::{FailureAction, Warning},
        outcome::Decision,
        session::{Phase, SessionEvent, SessionHooks, worker::publish},
        state::{JsonState, worker::private},
        stream::ProviderResult,
    };

    struct Status;
    impl SessionHooks for Status {
        fn event(
            &mut self,
            event: &SessionEvent,
            context: &ProviderContext,
            decision: &mut Decision,
        ) -> ProviderResult<()> {
            if event.phase != Phase::Connected {
                return decision.fulfill(Ok(()));
            }
            let result = private().and_then(|state| {
                let status: Option<[u8; 2]> = call(
                    state,
                    &Requirement::new("example.preferences", 2, 0),
                    "status",
                    &Vec::<u8>::new(),
                )
                .ok();
                state.update_json(
                    "connected",
                    2,
                    |previous: Option<(u64, Option<[u8; 2]>)>| {
                        Ok((previous.map_or(1, |(n, _)| n.saturating_add(1)), status))
                    },
                )
            });
            if result.is_err() {
                *decision = Decision::explained(
                    context.logger(),
                    Warning::new(
                        "The connection count could not be saved",
                        "Private storage was unavailable or contested",
                        "The stream continues with the previous count",
                    )
                    .for_operation("connected", FailureAction::Degrade),
                );
                return Ok(());
            }
            decision.fulfill(Ok(()))
        }
    }
    publish("example.portable-status", Status)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() -> Result<(), &'static str> {
    Err("The portable session graph worker requires Linux or Windows.")
}
