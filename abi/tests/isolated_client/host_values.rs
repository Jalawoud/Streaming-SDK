//! Host-side value projections on entirely synthetic local data. All opened
//! objects are private to this process. No host capability or peer is shared.
use super::{Endpoint, Result, Value, bytes, call, json, parse};
use streaming_host_network_reporting::{Classification, ReasonCode};
use streaming_host_sdk::drivers::{DriverDependency, LINUX_VIBESHINE_DRM, Requirement};
use streaming_host_seat_helpers::PacingPolicy;
use streaming_host_services::{POLICY_VERSION, drivers};

#[path = "../../src/console/tests_packages.rs"]
mod packages;

fn console() -> Result<Value> {
    let mut api = Endpoint::open("console", b"{}")?;
    for (method, input) in [
        ("seat.validate", packages::seat_package()),
        ("web.validate", packages::web_package()),
    ] {
        assert!(api.call(method, &input[..input.len() - 1]).is_err());
        assert_eq!(api.call(method, &input)?, b"null");
    }
    let raw = [4, 5, 6, 80, 93, 15];
    for invalid in [&raw[..5], &[4, 5, 6, 80, 93, 51]] {
        assert!(api.call("seat.pacing.decode", invalid).is_err());
        assert!(PacingPolicy::decode(invalid).is_err());
    }
    let actual = parse(&api.call("seat.pacing.decode", &raw)?);
    let p = PacingPolicy::decode(&raw).unwrap();
    assert_eq!(
        actual,
        json!({
            "overload_samples":p.overload_samples,"contention_samples":p.contention_samples,
            "recovery_samples":p.recovery_samples,"overload_floor":p.overload_floor,
            "contention_floor":p.contention_floor,"recovery_multiplier":p.recovery_multiplier,
        })
    );
    Ok(actual)
}

fn reporting() -> Result<Value> {
    let mut api = Endpoint::open("reporting", b"{}")?;
    assert!(api.call("reason.all", b"extra").is_err());
    let reasons = parse(&api.call("reason.all", b"")?);
    let rows = reasons.as_array().unwrap();
    assert_eq!(rows.len(), ReasonCode::ALL.len());
    for (&code, row) in ReasonCode::ALL.iter().zip(rows) {
        let classification = match code.classification() {
            Classification::Critical => "critical",
            Classification::SecurityPolicy => "security_policy",
            Classification::Warning => "warning",
            Classification::Informational => "informational",
        };
        assert_eq!(ReasonCode::from_code(code.as_str()), Some(code));
        assert_eq!(
            *row,
            json!({"reason":code.as_str(), "classification":classification, "summary":code.summary()})
        );
        assert_eq!(call(&mut api, "reason.get", json!(code.as_str()))?, *row);
    }
    assert!(ReasonCode::from_code("NOT_REGISTERED").is_none());
    assert_eq!(
        call(&mut api, "reason.get", json!("NOT_REGISTERED"))?,
        Value::Null
    );

    let good = DriverDependency::new("linux.module.demo", Requirement::Optional);
    let invalid = DriverDependency::new("invalid name", Requirement::Required);
    assert!(good.valid_id() && !invalid.valid_id());
    assert_eq!(call(&mut api, "driver.new", json!(good))?, json!(good));
    assert_eq!(call(&mut api, "driver.valid_id", json!(invalid))?, false);
    for (list, expected) in [
        (vec![good.clone()], true),
        (vec![good.clone(), invalid], false),
        (vec![good.clone(), good], false),
    ] {
        assert_eq!(DriverDependency::valid_list(&list), expected);
        assert_eq!(call(&mut api, "driver.valid_list", json!(list))?, expected);
    }
    Ok(reasons)
}

fn admission() -> Result<Value> {
    let mut ids = Vec::new();
    for (session, kind) in [(false, "request"), (true, "session")] {
        let mut api = Endpoint::open("admission", &bytes(json!({"session":session})))?;
        let id = parse(&api.call("target", b"")?);
        assert_eq!(id["kind"], kind);
        assert!(id["serial"].as_u64().unwrap() > 0);
        assert_eq!(parse(&api.call("target", b"")?), id);
        ids.push(id);
        assert_eq!(parse(&api.call("policy", b"")?), POLICY_VERSION);
        for driver in [LINUX_VIBESHINE_DRM, "unknown"] {
            assert_eq!(
                call(&mut api, "driver.name", json!(driver))?,
                json!(drivers::name(driver))
            );
        }
        assert_eq!(parse(&api.call("audit", b"")?), json!([]));
        assert_eq!(parse(&api.call("enforcement", b"")?), Value::Null);
        if session {
            api.call("settle", b"")?;
        }
    }
    assert_ne!(ids[0]["serial"], ids[1]["serial"]);
    Ok(json!({"policy":POLICY_VERSION, "targets":ids, "driver":drivers::name(LINUX_VIBESHINE_DRM)}))
}

fn security() -> Result<Value> {
    // Review a synthetic declaration only. No activation or grant is issued.
    let operation = |name: &str| json!({"interface":"example.pure", "major":1, "operation":name});
    let names = ["ordinary", "user_only", "admin", "root_only"];
    let rules = names.map(|name| json!({"operation":operation(name),"access":name}));
    let mut api = Endpoint::open("security", &bytes(json!({"rules":rules})))?;
    let bad = json!({"rules":[{"operation":operation("sample"),"access":"unknown"}]});
    assert!(Endpoint::open("security", &bytes(bad)).is_err());
    let mut available = json!({});
    for (level, expected) in [
        ("user", vec!["ordinary", "user_only"]),
        ("admin", vec!["admin", "ordinary"]),
        ("root", vec!["admin", "ordinary", "root_only"]),
    ] {
        let request = json!({"level":level, "optional":names.map(operation)});
        let listed = call(&mut api, "available", request)?;
        assert_eq!(
            listed,
            json!(expected.iter().map(|n| operation(n)).collect::<Vec<_>>())
        );
        available[level] = json!(expected);
    }
    assert_eq!(
        parse(&api.call("audit", b"")?),
        json!({"entries":[],"dropped":0})
    );
    Ok(available)
}

pub(super) fn run() -> Result<Value> {
    Ok(
        json!({"pacing":console()?,"reasons":reporting()?,"admission":admission()?,"available":security()?}),
    )
}
