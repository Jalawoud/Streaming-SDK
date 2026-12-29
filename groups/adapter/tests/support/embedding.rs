//! One compilation per C example. The test host alone loads the authored
//! images in process. Applications do not opt into this comparison.
use super::*;
use std::sync::Arc;
use streaming_host_plugins::interfaces::{SessionInterfaces, TopicConfig};
use streaming_host_sdk::{
    interfaces::{Descriptor, Services, extensions::Cursor},
    lifecycle::ProviderScope,
    outcome::Decision,
};
use streaming_peer_worker::{PeerQuery, TrustedTable, trusted_router};

fn descriptor(name: &str) -> Descriptor {
    let (id, minor, ops) = match name {
        "meter" => (METER, 1, METER_METHODS),
        "panel" => (PANEL, 0, PANEL_METHODS),
        _ => panic!("unexpected fixture"),
    };
    Descriptor {
        id: id.into(),
        major: 1,
        minor,
        client_crate: None,
        operations: ops.iter().map(|op| (*op).to_owned()).collect(),
    }
}

fn table(path: &Path) -> Result<TrustedTable, Error> {
    let (library, _) = image::load(path)?;
    // SAFETY: only our test-authored v1 binaries are opened here. This is
    // the same exported factory already verified by image::load. Pin the
    // same library handle until the peer closes on its provider thread.
    unsafe {
        let query = *library.get::<PeerQuery>(b"streaming_peer_query_v1\0")?;
        Ok(TrustedTable::query(query, library)?)
    }
}

fn register(
    session: &mut SessionInterfaces,
    packages: &Fixture,
    name: &str,
    outer: &[Operation],
    inner: &[Operation],
) -> Result<(), Error> {
    let path = library(packages.directory.path(), name);
    let expected = descriptor(name);
    let interface = expected.id.clone();
    let approved = inner.to_owned();
    session.register_builtin(name, &interface, 1, outer, move |ctx, services| {
        let selected: Vec<_> = expected.operations.iter().map(String::as_str).collect();
        Ok(trusted_router(
            table(&path)?,
            &expected,
            &selected,
            &approved,
            services,
            ctx,
        )?)
    })?;
    Ok(())
}

fn session() -> Result<SessionInterfaces, Error> {
    let mut host = SessionInterfaces::new(None)?;
    host.register_topic(TopicConfig {
        name: STATUS.name().into(),
        capacity: 2,
    })?;
    Ok(host)
}

fn operator() -> Vec<Operation> {
    ["meter", "panel"]
        .into_iter()
        .flat_map(|name| {
            let api = descriptor(name);
            api.operations.into_iter().map(move |operation| Operation {
                interface: api.id.clone(),
                major: 1,
                operation,
            })
        })
        .collect()
}

fn invoke(services: &dyn Services, id: &str, method: &str, data: Value) -> Value {
    let answer = services
        .invoke_reported(&Requirement::new(id, 1, 0), method, &data.to_string())
        .unwrap();
    assert_eq!(answer.decision, Decision::fulfilled());
    serde_json::from_str(&answer.result.unwrap()).unwrap()
}

fn exercise(mut run: impl FnMut(&str, &str, Value) -> Value) {
    assert_eq!(run(PANEL, "status", Value::Null), Value::Null);
    assert_eq!(run(PANEL, "show", json!(21)), 42);
    for n in [7, 17, 26] {
        assert_eq!(run(METER, "sample", json!(n)), n);
    }
    // Snapshot reads cannot advance the panel instance's cursor.
    assert_eq!(run(PANEL, "status", Value::Null), 26);
    assert_eq!(run(PANEL, "next", Value::Null), 17);
    assert_eq!(run(PANEL, "status", Value::Null), 26);
    assert_eq!(run(PANEL, "next", Value::Null), 26);
    assert_eq!(run(PANEL, "next", Value::Null), Value::Null);
    assert_eq!(run(METER, "remember", json!(17)), false);
    assert_eq!(run(METER, "read", Value::Null), Value::Null);
    assert_eq!(run(PANEL, "forward", Value::Null), Value::Null);
    assert_eq!(run(PANEL, "recall", Value::Null), Value::Null);
}

#[test]
fn same_images_use_scoped_host_and_isolated_services() -> Result<(), Error> {
    let packages = Fixture::new()?;
    let meter = [Operation::publish(&STATUS)];
    let panel = [Operation::method(DOUBLE), Operation::read(&STATUS)];
    let installs = [
        packages.install("meter", &meter, None),
        packages.install("panel", &panel, None),
    ];
    let grants = operator();
    {
        let mut host = session()?;
        register(&mut host, &packages, "meter", &meter, &meter)?;
        register(&mut host, &packages, "panel", &panel, &panel)?;
        let user = host.builtin("operator", &grants)?;
        exercise(|id, op, v| invoke(&user, id, op, v));
        let audit = host.recent_calls();
        assert!(audit.iter().any(|call| {
            call.effect == Operation::method(DOUBLE)
                && call
                    .chain
                    .iter()
                    .map(|hop| hop.owner.as_str())
                    .eq(["builtin:operator", "builtin:panel"])
        }));
        let read = [Operation::read(&STATUS)];
        let reader = host.builtin("reader", &read)?;
        let delivered = STATUS.next(&reader, &mut Cursor::default())?.unwrap();
        assert_eq!(
            (
                delivered.event.sequence,
                delivered.missed,
                delivered.event.payload
            ),
            (2, 1, 17)
        );
        assert_eq!(delivered.event.publisher, "builtin:meter");
        assert_eq!(STATUS.latest(&reader)?.unwrap().payload, 26);
        let rejected = DOUBLE.call_reported(&user, &201)?;
        assert!(rejected.result.is_err());
        rejected.decision.check_result(false)?;
    }
    for item in &installs {
        let name = item["id"].as_str().unwrap();
        let bytes = pin(&library(packages.directory.path(), name));
        assert_eq!(bytes, item["image"]);
        println!("peer_image {name} {}", bytes["sha256"]);
    }
    let group = packages.launch(&installs, false)?;
    exercise(|id, op, v| call(&group, id, op, v));
    group.revoke("meter")?;
    assert_eq!(call(&group, PANEL, "show", json!(21)), 21);
    assert_eq!(call(&group, PANEL, "status", Value::Null), Value::Null);
    drop(group);

    // A replacement host session receives no old snapshots or peers.
    let mut host = session()?;
    register(&mut host, &packages, "panel", &panel, &panel)?;
    let user = host.builtin("operator", &grants)?;
    assert_eq!(invoke(&user, PANEL, "show", json!(21)), 21);
    assert_eq!(invoke(&user, PANEL, "status", Value::Null), Value::Null);
    assert_eq!(
        user.resolve(&DOUBLE.requirement()),
        Err(InterfaceError::MissingProvider)
    );
    println!(
        "PASS same peer images, scoped discovery, RPC, status history, snapshot, missing peer and revocation"
    );
    Ok(())
}

#[test]
fn wrapper_and_host_grants_are_each_necessary() -> Result<(), Error> {
    let packages = Fixture::new()?;
    let publish = [Operation::publish(&STATUS)];
    let subscribe = [
        Operation::method(DOUBLE),
        Operation::method(READ),
        Operation::read(&STATUS),
    ];
    let grants = operator();
    for host_denies in [true, false] {
        let mut host = session()?;
        register(&mut host, &packages, "meter", &publish, &publish)?;
        let (outer, inner) = if host_denies {
            (&[][..], &subscribe[..])
        } else {
            (&subscribe[..], &[][..])
        };
        register(&mut host, &packages, "panel", outer, inner)?;
        let user = host.builtin("operator", &grants)?;
        assert_eq!(invoke(&user, METER, "sample", json!(13)), 13);
        assert_eq!(invoke(&user, PANEL, "show", json!(21)), 21);
        assert_eq!(invoke(&user, PANEL, "forward", Value::Null), Value::Null);
        assert_eq!(invoke(&user, PANEL, "status", Value::Null), Value::Null);
        assert_eq!(invoke(&user, PANEL, "next", Value::Null), Value::Null);
        let read = [Operation::read(&STATUS)];
        assert_eq!(
            STATUS
                .latest(&host.builtin("reader", &read)?)?
                .unwrap()
                .payload,
            13
        );
        // No peer resolution, forwarded call or topic read reached dispatch.
        assert!(
            !host
                .recent_calls()
                .iter()
                .any(|call| call.chain.len() > 1 && subscribe.contains(&call.effect))
        );
    }
    let mut host = session()?;
    register(&mut host, &packages, "meter", &publish, &[])?;
    register(&mut host, &packages, "panel", &subscribe, &subscribe)?;
    let user = host.builtin("operator", &grants)?;
    assert_eq!(invoke(&user, METER, "sample", json!(13)), 13);
    assert_eq!(invoke(&user, PANEL, "show", json!(21)), 42);
    assert_eq!(invoke(&user, PANEL, "status", Value::Null), Value::Null);
    Ok(())
}

struct Empty;

impl Services for Empty {
    fn resolve(&self, _: &Requirement) -> Result<Descriptor, InterfaceError> {
        unreachable!()
    }
    fn invoke(&self, _: &Requirement, _: &str, _: &str) -> Result<String, InterfaceError> {
        unreachable!()
    }
}

#[test]
fn table_binding_selection_and_provider_retirement() -> Result<(), Error> {
    let packages = Fixture::new()?;
    let file = library(packages.directory.path(), "meter");
    let mut lifetime = ProviderScope::new(Logger::new(|_| Ok(())));
    let ctx = lifetime.context();
    let open = |api: &Descriptor, entries: &[&str], grants: &[Operation]| {
        trusted_router(
            table(&file).unwrap(),
            api,
            entries,
            grants,
            Arc::new(Empty),
            &ctx,
        )
    };
    let mut api = descriptor("meter");
    api.minor = 2;
    assert!(open(&api, &["sample"], &[]).is_err());
    api.minor = 1;
    for invalid in [&[][..], &["sample", "sample"], &["unknown"]] {
        assert!(open(&api, invalid, &[]).is_err());
    }
    for op in [
        Operation::private_storage()[1].clone(),
        FileAction::Read.operation("input")?,
    ] {
        assert!(open(&api, &["sample"], &[op]).is_err());
    }
    let mut router = open(&api, &["sample"], &[])?;
    assert_eq!(router.descriptor().operations, ["sample"]);
    lifetime.started();
    let request = |op: &str| Invocation {
        caller: "test".into(),
        operation: op.into(),
        payload: "21".into(),
    };
    assert!(
        router
            .dispatch_reported(request("double"), &ctx)?
            .result
            .is_err()
    );
    assert_eq!(
        router.dispatch_reported(request("sample"), &ctx)?.result?,
        "21"
    );
    lifetime.finish();
    assert!(
        router
            .dispatch_reported(request("sample"), &ctx)?
            .result
            .is_err()
    );
    assert!(open(&api, &["sample"], &[]).is_err());
    Ok(())
}
