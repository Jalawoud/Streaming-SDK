//! Notifications carry metadata only. No desktop, GPU, capture device,
//! display server or raw frame participates.
use super::{
    fixture,
    samples::{FIRST, LAST},
};
use std::{
    io,
    sync::mpsc,
    time::{Duration, Instant},
};
use streaming_host_plugins::{
    Database, Error,
    interfaces::{CaptureDiagnostics, Grant, SessionInterfaces},
    sdk::{
        interfaces::{InterfaceError, capture_observer::Observation},
        logging::{Diagnostic, Logger},
    },
};

const WAIT: Duration = Duration::from_secs(3);

pub fn verify(graph: &SessionInterfaces, db: &Database) -> Result<(), Error> {
    const ID: &str = "fixture.metadata";
    let ops = [Grant {
        interface: "streaming.worker".into(),
        major: 1,
        operation: "observe".into(),
    }];
    let package = fixture::sign(ID, &ops)?;
    assert!(graph.launch_capture_observer(&package).is_err());
    let approval = fixture::approve(db, ID, &ops)?;
    let mut default = graph.launch_capture_observer(&package)?;
    let (send, records) = mpsc::channel();
    let diagnostics = CaptureDiagnostics::with_sink(Logger::with_diagnostics(move |record| {
        let _ = send.send(record.clone());
        Ok(())
    }));
    let mut checked = graph.launch_capture_observer_with_diagnostics(&package, &diagnostics)?;
    for observer in [&mut checked, &mut default] {
        for sample in [FIRST, LAST] {
            // The production host reads each typed acknowledgement with
            // capture_observer::exchange_reported and checks the disposition.
            observer.observe(&sample, Instant::now() + WAIT)?;
        }
    }
    assert!(graph.recent_calls().iter().any(|call| {
        call.delegated
            && call.effect == ops[0]
            && call.chain.last().is_some_and(|p| p.owner == approval.owner)
            && call.decision == streaming_security::Decision::Granted
    }));
    let next = Observation {
        attempt: 40,
        ..FIRST
    };
    let error = checked.observe(&next, Instant::now() + WAIT).unwrap_err();
    assert_eq!(
        error
            .get_ref()
            .and_then(|e| e.downcast_ref::<InterfaceError>()),
        Some(&InterfaceError::Busy)
    );
    let Diagnostic::Warning(warning) = records.recv_timeout(WAIT)? else {
        return Err("missing host capture retirement warning".into());
    };
    assert_eq!(warning.operation, "virtual_screen.observe");
    assert_eq!(warning.reason, "No metadata slot");
    assert_eq!(warning.audit_id, Some(82));
    assert_eq!(
        checked
            .observe(&next, Instant::now() + WAIT)
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotConnected
    );
    fixture::revoke(db, approval)?;
    assert_eq!(
        default
            .observe(&next, Instant::now() + WAIT)
            .unwrap_err()
            .kind(),
        io::ErrorKind::PermissionDenied
    );
    fixture::report(
        "PASS signed_capture_observer both launch modes, publish and exchange_reported, 1280x720 metadata sequence 97, typed Busy with audit 82, retirement and revocation",
    );
    Ok(())
}
