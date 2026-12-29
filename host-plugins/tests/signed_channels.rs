//! Sign the separately built embedded SDK worker and exercise its actual
//! one-shot and call-scoped network brokers under Bubblewrap or AppContainer.
#![cfg(any(target_os = "linux", windows))]
#[path = "fixtures/enrollment.rs"]
mod fixture;
#[path = "signed_channels/loopback.rs"]
mod loopback;

use loopback::Peers;
use serde_json::Value;
use std::{path::Path, sync::Arc};
use streaming_host_plugins::{
    Database, Error, PluginSettings,
    interfaces::{Grant, PeerGrant, SessionInterfaces},
    sdk::{interfaces::Method, outcome::Decision, privileges::Level},
    services::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog},
};

const EXAMPLE: &str = "signed_channels_worker";
const EXCHANGE: Method<Value, Value> = Method::new("example.channels", 1, 0, "exchange");

fn worker(operation: &str) -> Grant {
    Grant {
        interface: "streaming.worker".into(),
        major: 1,
        operation: operation.into(),
    }
}

fn graph(db: &Database, audit: &Arc<MemoryAuditRecorder>) -> Result<SessionInterfaces, Error> {
    #[cfg(target_os = "linux")]
    let account =
        rustix::process::geteuid()
            .is_root()
            .then_some(streaming_sandbox::WorkerAccount {
                uid: 65534,
                gid: 65534,
            });
    #[cfg(windows)]
    let account = None;
    let network = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
    Ok(SessionInterfaces::with_network(account, network)?
        .with_settings(PluginSettings::new(db.clone())))
}

fn exchange_once(
    db: &Database,
    owner: &str,
    task: &Value,
    run: impl FnOnce() -> Result<(), Error>,
) -> Result<Value, Error> {
    let input = serde_json::to_vec(task)?;
    db.initialize_builtin("fixture", |tx, _| {
        tx.execute(
            "INSERT INTO module_records(owner,key,value) VALUES(?1,'challenge',?2)",
            (owner, input),
        )?;
        Ok(())
    })?;
    run()?;
    let receipt: Vec<u8> = db.read_builtin(|tx| {
        Ok(tx.query_row(
            "SELECT value FROM module_records WHERE owner=?1 AND key='receipt'",
            [owner],
            |row| row.get(0),
        )?)
    })?;
    Ok(serde_json::from_slice(&receipt)?)
}

fn consumer(db: &Database, named: bool) -> Result<(), Error> {
    let id = if named {
        "fixture.peers"
    } else {
        "fixture.network"
    };
    let audit = Arc::new(MemoryAuditRecorder::new(32.try_into()?));
    let graph = graph(db, &audit)?;
    let peers = Peers::new()?;
    if named {
        peers.direct_udp()?;
    }
    let media = peers.media(named)?;
    let mut grants = if named {
        PeerGrant::operations(&media.peers)?
    } else {
        vec![worker("network")]
    };
    grants.push(worker("state"));
    let module = fixture::sign_worker(EXAMPLE, id, &grants, &[])?;
    let run = || graph.run_consumer_with_media(db, &module, &[], &media);
    #[cfg(windows)]
    if !named {
        let error = run().unwrap_err();
        assert_eq!(
            error.to_string(),
            "Windows workers require individually named network peers"
        );
        assert!(
            streaming_host_plugins::permissions::list(db)?
                .iter()
                .all(|review| !review.owner.ends_with(":fixture.network"))
        );
        assert!(audit.snapshot()?.is_empty());
        peers.idle();
        fixture::report(
            "PASS signed_legacy_network_windows broad TCP and UDP lists rejected before review, no socket opened",
        );
        return Ok(());
    }
    assert!(run().is_err());
    peers.idle();
    let approval = fixture::approve(db, id, &grants)?;
    let owner = &approval.owner;
    peers.exchange(&audit, owner, false, true, |task| {
        exchange_once(db, owner, task, run)
    })?;
    fixture::revoke(db, approval)?;
    assert!(run().is_err());
    assert_eq!(audit.snapshot()?.len(), 4);
    peers.idle();
    if named {
        fixture::report(
            "PASS signed_udp_address direct host local_addr matched the datagram source, isolated sender received only the remote peer",
        );
        fixture::report(
            "PASS signed_channels named TCP and UDP each verified a fresh 32-byte challenge, idle polling, flush, close and stale handles checked, two unapproved peers idle with matching owner, purpose, reason and audit ID, pending and revoked launches refused",
        );
        fixture::report(
            "PASS signed_worker_context one-shot callback reserved resources, registered cleanup, logged, exchanged one bounded helper job, checked cancellation, negotiated reported invocation and returned an acknowledged completion",
        );
        fixture::report(
            "PASS signed_protected_denial ordinary user worker read its state and received Unavailable for both protected read and compare-exchange",
        );
    } else {
        fixture::report(
            "PASS signed_legacy_network Linux worker network grant retained exact TCP and UDP peers, verified two loopback proofs and two audited denials, revoked launch refused",
        );
    }
    Ok(())
}

fn provider(db: &Database) -> Result<(), Error> {
    let id = "fixture.scoped";
    let audit = Arc::new(MemoryAuditRecorder::new(32.try_into()?));
    let mut graph = graph(db, &audit)?;
    let peers = Peers::new()?;
    let media = peers.media(true)?;
    let grants = PeerGrant::operations(&media.peers)?;
    let module = fixture::sign_worker(EXAMPLE, id, &grants, &[])?;
    let register = |graph: &mut SessionInterfaces| {
        graph.register_with_media(&module, EXCHANGE.interface, EXCHANGE.major, &media)
    };
    assert!(register(&mut graph).is_err());
    let approval = fixture::approve(db, id, &grants)?;
    register(&mut graph)?;
    let caller = [Grant::method(EXCHANGE)];
    let service = graph.builtin("probe", &caller)?;
    let without_peers = || {
        peers.exchange(&audit, &approval.owner, true, false, |task| {
            let result = EXCHANGE.call_reported(&service, task)?;
            assert_eq!(result.decision, Decision::fulfilled());
            Ok(result.result?)
        })
    };
    without_peers()?;
    // Only reviewed hops can carry worker resource grants. A configured
    // built-in caller cannot delegate these by adding strings to its routes.
    let consumer_id = "fixture.scoped.caller";
    let required = [&grants[..], &caller, &[worker("state")]].concat();
    let consumer = fixture::sign_worker(EXAMPLE, consumer_id, &required, &[])?;
    let run = || graph.run_consumer_with_media(db, &consumer, &caller, &media);
    assert!(run().is_err());
    let approved = fixture::approve(db, consumer_id, &required)?;
    peers.exchange(&audit, &approval.owner, true, true, |task| {
        exchange_once(db, &approved.owner, task, run)
    })?;
    fixture::revoke(db, approved)?;
    without_peers()?;
    fixture::revoke(db, approval)?;
    assert!(EXCHANGE.call(&service, &Value::Null).is_err());
    assert_eq!(audit.snapshot()?.len(), 12);
    peers.idle();
    fixture::report(
        "PASS signed_scoped_network provider negotiated scoped network, caller without both grants denied before and after the authorized exchange, two verified peers and ten matched denials, revoked provider unavailable",
    );
    Ok(())
}

fn host(root: &Path) -> Result<(), Error> {
    let db = Database::open(&root.join("approvals.sqlite"))?;
    assert!(worker("protected").validate(Level::User).is_err());
    #[cfg(windows)]
    {
        let protected = fixture::sign_worker_at_level(
            EXAMPLE,
            "fixture.windows",
            &[worker("protected")],
            &[],
            Level::Admin,
        )?;
        let error = protected.review_standalone(&db, true).unwrap_err();
        assert_eq!(
            error.to_string(),
            "protected worker storage is unavailable in AppContainer"
        );
        fixture::report(
            "PASS signed_protected_windows AppContainer standalone review rejected a protected deployment",
        );
    }
    consumer(&db, true)?;
    consumer(&db, false)?;
    provider(&db)
}

#[test]
#[ignore = "requires the signed_channels.py worker and native OS isolation"]
fn signed_channels() -> Result<(), Error> {
    fixture::run("signed-channels", host)
}
