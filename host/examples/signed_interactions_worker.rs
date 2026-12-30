//! SDK-only worker for the signed interaction tests. The selected role
//! follows its actual broker approval. It never opens the host database.
#[path = "signed_interactions/samples.rs"]
mod samples;
use samples::{ART, FIRST, ID, LAST};
use streaming_host_sdk::{
    Worker,
    client::{self as api, Protocol, hooks},
    interfaces::{InterfaceError, capture_observer, catalog},
    logging::{FailureAction, Logger, Warning},
    outcome::Decision,
    privileges::{EffectiveGrants, Level},
    session::{CURRENT, Phase, StreamPlan},
    settings::{Field, FieldKind, Schema, Values},
    state::worker,
};
type Error = Box<dyn std::error::Error + Send + Sync>;

fn main() -> Result<(), Error> {
    let grants = EffectiveGrants::from_env()?.ok_or("missing worker approval")?;
    assert_eq!(grants.level(), Level::User);
    assert!(std::env::var_os("STREAMING_STREAMING_CHANNEL").is_none());
    assert!(std::env::var_os("STREAMING_ENCODER_CHANNEL").is_none());
    if grants.allows("streaming.worker", 1, "observe") {
        return publish_observer();
    }
    if grants.allows(
        catalog::LIST.interface,
        catalog::LIST.major,
        catalog::LIST.operation,
    ) {
        return discover();
    }
    if grants.allows(CURRENT.interface, CURRENT.major, CURRENT.operation) {
        assert_eq!(grants.operations().len(), 1);
        return snapshot();
    }
    assert!(grants.operations().is_empty());
    if std::env::var_os(worker::COMPLETION_ENV).is_some() {
        return Worker::run_with_context(|host, _, decision| -> Result<(), Error> {
            assert_eq!(CURRENT.call(host, &()), Err(InterfaceError::Denied));
            decision.fulfill(Ok(()))
        });
    }
    api::worker::router(Projection)?.publish()?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn snapshot() -> Result<(), Error> {
    Err("session snapshots require a private worker channel".into())
}

#[cfg(any(target_os = "linux", windows))]
fn snapshot() -> Result<(), Error> {
    use samples::SNAPSHOT;
    use streaming_host_sdk::interfaces::worker::Router;
    let host = worker::private()?;
    let mut router = Router::new(SNAPSHOT.interface, SNAPSHOT.major, SNAPSHOT.min_minor);
    router.add(SNAPSHOT, move |caller, (), decision| {
        assert_eq!(caller, "builtin:viewer");
        let reply = CURRENT.call_reported(host, &())?;
        *decision = reply.decision;
        reply.result
    })?;
    router.publish()?;
    Ok(())
}

fn publish_observer() -> Result<(), Error> {
    let mut next = [FIRST, LAST].into_iter();
    capture_observer::publish(move |sample, decision| {
        if let Some(expected) = next.next() {
            assert_eq!(sample, expected);
            return decision.fulfill(Ok(()));
        }
        assert_eq!(sample.attempt, 40);
        *decision = Decision::explained(
            &Logger::new(|_| Ok(())),
            Warning::new("Sample skipped", "No metadata slot", "The observer stops")
                .for_operation("observe", FailureAction::FailOperation)
                .with_audit_id(82),
        );
        Err(InterfaceError::Busy)
    })?;
    Ok(())
}

fn discover() -> Result<(), Error> {
    Worker::run_with_context(|services, _, decision| -> Result<(), Error> {
        let list = catalog::discover(services).collect::<Result<Vec<_>, _>>()?;
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, catalog::LIST.interface);
        assert_eq!(list[0].operations, [catalog::LIST.operation]);
        assert_eq!(list[1].id, api::INTERFACE);
        assert_eq!(list[1].operations, [api::PAGE.method.operation]);
        assert_eq!(
            api::ARTWORK
                .method
                .call(services, &api::AssetRequest { id: ID, offset: 0 }),
            Err(InterfaceError::Denied)
        );
        decision.fulfill(Ok(()))
    })
}

struct Projection;

impl Protocol for Projection {
    fn manifest(&self) -> api::Manifest {
        api::Manifest {
            settings: Some(
                Schema::from_fields(
                    "Studio",
                    [Field::new(
                        "show_name",
                        "Display name",
                        FieldKind::Boolean { default: true },
                    )],
                )
                .unwrap(),
            ),
            listen: vec![hooks::Stage::BeforeCatalog],
            ..Default::default()
        }
    }
    fn interpret(&self, request: &api::Request, _: &Logger, d: &mut Decision) -> api::Profile {
        let active = request.paired && request.path == "/applist";
        d.fulfill(api::Profile {
            active,
            catalog: api::Catalog {
                desktop: active.then(|| api::Entry {
                    id: ID,
                    name: "Studio".into(),
                    uuid: "2bff3d0e-91dc-4035-bcc8-205f547c032d".into(),
                }),
                ..Default::default()
            },
            ..Default::default()
        })
    }
    fn event(&self, event: &hooks::Event, _: &Logger, d: &mut Decision) -> hooks::Advice {
        assert_eq!(event.stage, hooks::Stage::BeforeCatalog);
        d.fulfill(hooks::Advice {
            require: vec![hooks::Requirement::Paired],
        })
    }
    fn validate(&self, edits: &Values, _: &Logger, d: &mut Decision) -> bool {
        d.fulfill(edits.get("show_name") == Some(&true.into()))
    }
    fn page(&self, page: &api::Page, _: &Logger, d: &mut Decision) -> Vec<api::Row> {
        d.fulfill(
            page.entries
                .iter()
                .map(|entry| api::Row {
                    title: format!("Remote {}", entry.name),
                    ..entry.into()
                })
                .collect(),
        )
    }
    fn artwork(&self, id: u32) -> Option<&[u8]> {
        (id == ID).then_some(ART)
    }
    fn plan(&self, request: &api::Launch, _: &Logger, d: &mut Decision) -> api::Plan {
        assert_eq!(request.app.id, ID);
        d.fulfill(api::Plan {
            observe_stream: true,
            scale_percent: Some(75),
            ..Default::default()
        })
    }
    fn stream(&self, update: &api::StreamUpdate, _: &Logger, d: &mut Decision) -> StreamPlan {
        assert_eq!(update.event.stream.app_id, ID);
        d.fulfill(StreamPlan {
            rumble_percent: (update.event.phase == Phase::Preparing).then_some(42),
            ..Default::default()
        })
    }
}
