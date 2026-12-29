//! Compare the exact requests delivered to a trusted callback and to a
//! signed worker. Use only a disposable database and synthetic identities.
use super::*;

fn recent(pairing: &Pairing, owner: &str) -> Vec<Value> {
    pairing
        .host
        .database
        .read_builtin(|tx| {
            let mut statement = tx.prepare(
                "SELECT value FROM module_records WHERE owner=?1 AND key GLOB 'recent/*'",
            )?;
            let rows = statement.query_map([owner], |row| row.get::<_, Vec<u8>>(0))?;
            let mut data = Vec::<Value>::new();
            for row in rows {
                data.push(serde_json::from_slice(&row?)?);
            }
            data.sort_by_key(|entry| entry[0].as_u64().unwrap());
            Ok(data)
        })
        .unwrap()
}

#[test]
#[ignore = "requires the independently built client_stages worker and native isolation"]
fn all_signed_stages_match_trusted_request_outcomes() {
    let db = Database::new();
    let directory = db.0.with_extension("signed-stages");
    fs::create_dir(&directory).unwrap();
    let packages = Packages(directory);
    let graph = packages.sign("stages", "example.stages");
    let mut plan: Value = serde_json::from_slice(&fs::read(&graph).unwrap()).unwrap();
    plan["providers"][0]["interface"] = json!("example.stages");
    plan["providers"][0]["major"] = json!(1);
    plan["hooks"] = json!(
        Stage::ALL
            .iter()
            .map(|stage| {
                let name = stage.hook().name();
                json!({
                    "name":name, "timeout_ms":100,
                    "participants":[{"interface":"example.stages","major":1,"operation":name}]
                })
            })
            .collect::<Vec<_>>()
    );
    fs::write(&graph, serde_json::to_vec(&plan).unwrap()).unwrap();
    let (tx, rx) = mpsc::channel();
    let mut service = Service::configure(&db, |p| {
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let approval = review(&p, &graph);
        assert!(approval.private_defaults);
        assert!(approval.approved.iter().all(|op| op.is_private_storage()));
        p.with_client_extension("example.studio", example::Studio)
            .unwrap()
            .with_client_hooks("example.trusted", Stage::ALL, Trace(tx))
            .unwrap()
            .with_session_workers(&graph, host)
    });
    service.enable_streaming();
    let request = Device::new().hello("temporary");
    thread::scope(|scope| {
        let server = &service.server;
        let pending = scope.spawn(|| http(server, &request));
        let ticket = service
            .approval
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .ticket;
        assert!(service.pairing.submit_pin(ticket, PIN));
        assert_eq!(field(&pending.join().unwrap(), "paired"), "1");
    });
    let d = Device::new();
    service.pairing.host.trust(&d.cert, None).unwrap();
    assert_eq!(field(&get(&service, &d, "/serverinfo"), "PairStatus"), "1");
    assert!(get(&service, &d, "/applist").contains("Desktop"));
    service.assert_denial(&get(&service, &d, START), ReasonCode::AuthorizationDenied);
    save(
        &service,
        &d,
        json!({"studio_checkin":true,"studio_desktop":true}),
    );
    assert!(get(&service, &d, STATUS).ends_with("\r\n\r\nready"));
    assert_eq!(field(&get(&service, &d, START), "gamesession"), "1");
    assert_eq!(field(&get(&service, &d, "/cancel"), "cancel"), "1");
    let events = rx.try_iter().collect::<Vec<_>>();
    assert!((36..=64).contains(&events.len()));
    assert!(
        Stage::ALL
            .iter()
            .all(|s| events.iter().any(|e| e.stage == *s))
    );
    for status in [Outcome::Denied, Outcome::Completed] {
        assert!(
            events
                .iter()
                .any(|e| e.stage == Stage::AfterLaunch && e.outcome == Some(status))
        );
    }
    let expected: Vec<_> = events
        .iter()
        .enumerate()
        .map(|(index, e)| {
            json!([
                index,
                e.request_id,
                e.stage,
                e.operation,
                e.encrypted,
                e.device.is_some(),
                e.connected,
                e.app_id,
                e.outcome
            ])
        })
        .collect();
    let grant = review(&service.pairing, &graph);
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let recorded = loop {
        let seen = recent(&service.pairing, &grant.owner);
        if seen.len() >= expected.len() || std::time::Instant::now() >= deadline {
            break seen;
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(recorded, expected);
    let owner = grant.owner.clone();
    assert_eq!(
        decide(&service.pairing, grant, Action::Revoke).status,
        Status::Revoked
    );
    assert_eq!(field(&get(&service, &d, "/serverinfo"), "PairStatus"), "1");
    assert_eq!(rx.try_iter().count(), 6);
    assert_eq!(recent(&service.pairing, &owner), recorded);
    println!(
        "PASS signed client hook stages={} matching_records={} tasks=pair,discovery,catalog,action,launch,cancel denied_and_approved_launch=true revoked=true trusted_survives=true",
        Stage::ALL.len(),
        recorded.len()
    );
}

#[allow(dead_code)]
#[path = "../../../../../../../host/examples/client_access.rs"]
mod access;

fn exercise_device_rules(server: &Service) {
    use crate::client::access::OPERATIONS;
    let protocol = &server.pairing.protocol;
    let console = protocol.console();
    let keys = &console["devices"][0]["keys"];
    assert_eq!(keys.as_object().unwrap().len(), access::RULES.len());
    let mut allowed = json!({});
    for &(operation, key) in access::RULES {
        assert!(protocol.declared(operation));
        assert!(!protocol.permits(&json!({}), operation));
        allowed[keys[key].as_str().unwrap()] = json!(true);
    }
    assert!(protocol.validate_device(&mut allowed));
    let first = Device::new();
    let second = Device::new();
    for device in [&first, &second] {
        server.pairing.host.trust(&device.cert, None).unwrap();
    }
    save(server, &first, allowed.clone());
    assert_eq!(
        field(&get(server, &first, "/serverinfo"), "PairStatus"),
        "1"
    );
    assert!(get(server, &first, "/applist").contains("Desktop"));
    server.assert_denial(
        &get(server, &second, "/serverinfo"),
        ReasonCode::AuthorizationDenied,
    );
    for &(denied, key) in access::RULES {
        let mut restricted = allowed.clone();
        let storage = keys[key].as_str().unwrap();
        restricted[storage] = json!("true");
        assert!(!protocol.validate_device(&mut restricted));
        restricted[storage] = json!(false);
        assert!(protocol.validate_device(&mut restricted));
        for &(operation, _) in access::RULES {
            assert_eq!(
                protocol.permits(&restricted, operation),
                denied != operation
            );
        }
        let mask = protocol.grants(&restricted);
        for (bit, operation) in OPERATIONS {
            assert_eq!(mask.allows(bit), denied != operation);
        }
    }
    let mut without_cancel = allowed.clone();
    without_cancel[keys["cancel"].as_str().unwrap()] = json!(false);
    save(server, &first, without_cancel);
    assert_eq!(field(&get(server, &first, START), "gamesession"), "1");
    server.assert_denial(
        &get(server, &first, "/cancel"),
        ReasonCode::AuthorizationDenied,
    );
    save(server, &first, allowed);
    assert_eq!(field(&get(server, &first, "/cancel"), "cancel"), "1");
}

#[test]
fn trusted_device_policy_changes_effective_access() {
    let db = Database::new();
    let mut server = Service::configure(&db, |p| {
        p.with_client_extension("example.access", access::Policy)
            .unwrap()
    });
    server.enable_streaming();
    exercise_device_rules(&server);
    println!(
        "PASS trusted policy 17x17 device decisions, 8 session masks, default and malformed values, paired discovery, launch, denied then approved cancel"
    );
}

#[test]
#[ignore = "requires the independently built client_access worker and native isolation"]
fn signed_device_policy_changes_effective_access() {
    let db = Database::new();
    let directory = db.0.with_extension("signed-device-access");
    fs::create_dir(&directory).unwrap();
    let packages = Packages(directory);
    let graph = packages.sign("access", "example.access");
    let mut server = Service::configure(&db, |p| {
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let approval = review(&p, &graph);
        assert!(approval.private_defaults);
        p.with_client_extension_workers(&graph, host).unwrap()
    });
    server.enable_streaming();
    exercise_device_rules(&server);
    println!(
        "PASS signed policy 17x17 device decisions, 8 session masks, default and malformed values, paired discovery, launch, denied then approved cancel"
    );
}
