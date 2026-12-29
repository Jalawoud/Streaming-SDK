//! A read-only worker has CURRENT but no event, listener or private storage
//! grants. Compare each independent reply with the live host monitor.
use super::{client, enrollment, fixture, samples::SNAPSHOT};
use std::time::{Duration, Instant};
use streaming_host_plugins::{
    Error, PluginSettings,
    extensions::Extensions,
    interfaces::{Grant, SessionInterfaces, WorkerAccess, WorkerMedia},
    sdk::{
        interfaces::InterfaceError,
        lifecycle::ProviderScope,
        logging::Logger,
        outcome::Decision,
        session::{ApplicationPhase, CURRENT, Phase, SessionEvent, SessionSnapshot, StreamInfo},
    },
};

pub(super) fn verify(settings: &PluginSettings) -> Result<(), Error> {
    let db = settings.database();
    let id = "fixture.session.reader";
    let grants = [Grant::method(CURRENT)];
    let module = fixture::sign(id, &grants)?;
    let mut graph = enrollment::graph(settings)?;
    let mut session = Extensions::default();
    session.register_monitor(&mut graph)?;
    let register = |graph: &mut SessionInterfaces| {
        graph.register_with_access(
            &module,
            SNAPSHOT.interface,
            SNAPSHOT.major,
            &WorkerMedia::default(),
            &WorkerAccess {
                grants: grants.to_vec(),
                private_state: false,
            },
        )
    };
    assert!(register(&mut graph).is_err());
    let approval = fixture::approve(db, id, &grants)?;
    register(&mut graph)?;
    let viewer_grants = [Grant::method(SNAPSHOT)];
    let viewer = graph.builtin("viewer", &viewer_grants)?;
    let reference = graph.builtin("reference", &grants)?;
    assert_eq!(CURRENT.call(&viewer, &()), Err(InterfaceError::Denied));
    assert_eq!(SNAPSHOT.call(&reference, &()), Err(InterfaceError::Denied));

    let read = || -> Result<SessionSnapshot, Error> {
        let response = SNAPSHOT.call_reported(&viewer, &())?;
        assert_eq!(response.decision, Decision::fulfilled());
        let received = response.result?;
        assert_eq!(received, session.monitor().unwrap().snapshot());
        assert_eq!(received, CURRENT.call(&reference, &())?);
        Ok(received)
    };
    assert_eq!(read()?, SessionSnapshot::default());
    let deadline = || Instant::now() + Duration::from_secs(3);
    let stream = client::stream_info();
    let (bindings, mut watch) = session.begin(stream, deadline());
    let preparing = read()?;
    assert_eq!(
        preparing.active,
        Some(SessionEvent {
            stream,
            phase: Phase::Preparing
        })
    );
    let scope = ProviderScope::new(Logger::new(|_| Ok(())));
    let mut application = bindings.application(&scope.context());
    application(ApplicationPhase::Running);
    watch.activate();
    watch.connected();
    let connected = read()?;
    assert!(connected.revision > preparing.revision);
    assert_eq!(connected.application, Some(ApplicationPhase::Running));
    assert_eq!(
        connected.active,
        Some(SessionEvent {
            stream,
            phase: Phase::Connected
        })
    );

    // A separate signed worker on this same graph has no snapshot grant.
    let denied = "fixture.session.denied";
    let other = fixture::sign(denied, &[])?;
    assert!(graph.run_consumer(db, &other, &[]).is_err());
    let limited = fixture::approve(db, denied, &[])?;
    graph.run_consumer(db, &other, &[])?;
    fixture::revoke(db, limited)?;

    let mut concurrent = Extensions::default();
    let side = concurrent.enable_monitor();
    let second = StreamInfo {
        session_id: 77,
        generation: 81,
        ..stream
    };
    let (_, mut extra) = concurrent.begin(second, deadline());
    extra.activate();
    extra.connected();
    assert_eq!(side.snapshot().active.unwrap().stream, second);
    assert_eq!(read()?, connected);
    drop(extra);
    assert_eq!(read()?, connected);

    watch.pause();
    let paused = read()?;
    assert_eq!(paused.paused, Some(stream));
    assert!(paused.active.is_none());
    let resume = StreamInfo {
        generation: stream.generation + 1,
        resuming: true,
        ..stream
    };
    let (_, mut next) = session.begin(resume, deadline());
    let pending = read()?;
    assert_eq!(
        pending.active,
        Some(SessionEvent {
            stream: resume,
            phase: Phase::Preparing
        })
    );
    assert_eq!(pending.paused, Some(stream));
    next.activate();
    next.connected();
    watch.reattach();
    drop(watch);
    let current = read()?;
    assert_eq!(
        current.active,
        Some(SessionEvent {
            stream: resume,
            phase: Phase::Connected
        })
    );
    assert_eq!(current.application, Some(ApplicationPhase::Running));
    assert!(current.paused.is_none());
    drop(next);
    let released = read()?;
    assert!(released.revision > current.revision);
    assert!(
        released.active.is_none() && released.paused.is_none() && released.application.is_none()
    );
    fixture::revoke(db, approval)?;
    assert!(SNAPSHOT.call(&viewer, &()).is_err());
    fixture::report(
        "PASS signed_session_current read-only worker matched host snapshots, session 13 generation 42 paused and resumed at 43, independent session 77 invisible, release cleared state, missing grant and revoked calls denied",
    );
    Ok(())
}
