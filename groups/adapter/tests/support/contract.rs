use super::*;
use streaming_host_sdk::{
    logging::FailureAction,
    outcome::{Decision, Disposition},
};

pub(super) const ID: &str = "test.contract";
pub(super) const UNKNOWN: Method<(), ()> = Method::new(ID, 1, 0, "removed");
pub(super) const CHECK: Method<String, Value> = Method::new(ID, 1, 0, "check");

fn verify_rejection_and_diagnostics(fixture: &Fixture) -> Result<(), Error> {
    let worker = fixture.adapter["path"].as_str().unwrap();
    let rejected = Command::new(worker).arg("--native").output()?;
    assert!(!rejected.status.success());
    assert!(rejected.stdout.is_empty());
    // Stderr is an SDK diagnostic stream. Even a rejected launch must not
    // append an unstructured Rust error or echo any requested arguments.
    let _: Value = serde_json::from_slice(&rejected.stderr)?;

    let unavailable = Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into()));
    let mut outcome = ffi::Outcome::pending();
    outcome.action = 2;
    outcome.reason[..4].copy_from_slice(b"test");
    outcome.effect[..8].copy_from_slice(b"fallback");
    outcome.has_audit_id = 1;
    outcome.audit_id = 42;
    let carried = outcome.checked(true, &unavailable)?;
    assert_eq!(
        carried.disposition(),
        Disposition::Changed(FailureAction::UseFallback)
    );
    assert_eq!(carried.explanation().unwrap().audit_id, Some(42));
    assert!(outcome.checked(false, &unavailable).is_err());
    outcome.action = 1;
    assert!(outcome.checked(true, &unavailable).is_err());
    Ok(())
}

#[test]
fn callbacks_scopes_decisions_and_cleanup() -> Result<(), Error> {
    let fixture = Fixture::new()?;
    verify_rejection_and_diagnostics(&fixture)?;
    let marker = fixture.path("marker");
    fs::write(&marker, [53])?;
    // Embed only the disposable fixture's fixed path. No path comes from a
    // plugin or operator through the control protocol.
    #[cfg(target_os = "linux")]
    let path = std::os::unix::ffi::OsStrExt::as_bytes(marker.as_os_str())
        .iter()
        .map(|v| v.to_string());
    #[cfg(windows)]
    let path =
        std::os::windows::ffi::OsStrExt::encode_wide(marker.as_os_str()).map(|v| v.to_string());
    fs::write(
        fixture.path("marker.inc"),
        path.collect::<Vec<_>>().join(","),
    )?;
    compile(fixture.directory.path(), "contract")?;

    let trusted = fixture.trusted(&["contract"], &[Operation::method(CHECK)])?;
    let check = |name: &str| trusted_call(&trusted, "check", &json!(name).to_string());
    assert_eq!(check("direct"), 53);
    assert_eq!(check("instances"), 1);
    {
        let second = fixture.trusted(&["contract"], &[])?;
        assert_eq!(check("instances"), 2);
        assert_eq!(
            trusted_call(&second, "check", r#""budget""#),
            ffi::code(InterfaceError::Denied)
        );
    }
    assert_eq!(check("instances"), 1);
    println!("PASS trusted instance count 1, 2, 1 across open and close of the second table");
    assert_eq!(
        check("version"),
        ffi::code(InterfaceError::IncompatibleVersion)
    );
    assert_eq!(check("recurse"), ffi::code(InterfaceError::Busy));
    assert_eq!(check("budget"), ffi::code(InterfaceError::LimitExceeded));
    assert_eq!(check("budget"), ffi::code(InterfaceError::LimitExceeded));
    let no_call = Completion::run(|decision| {
        trusted.dispatch(
            Invocation {
                caller: "fixture".into(),
                operation: "check".into(),
                payload: r#""instances""#.into(),
            },
            decision,
        )
    });
    assert_eq!(no_call.result, Err(InterfaceError::Denied));
    no_call.decision.check_result(false)?;
    assert!(matches!(unit::Unit::current(), Err(InterfaceError::Denied)));
    drop(trusted);

    let grants = [
        Operation::method(DOUBLE),
        Operation::publish(&STATUS),
        Operation::read(&STATUS),
    ];
    let members = [
        fixture.install("meter", &grants, None),
        fixture.install("contract", &grants, None),
    ];
    for share in [false, true] {
        let group = fixture.launch(&members, share)?;
        let check = |name: &str| call(&group, ID, "check", json!(name));
        assert_eq!(check("direct"), 0);
        assert_eq!(check("recurse"), ffi::code(InterfaceError::Denied));
        assert_eq!(check("instances"), 1);
        for case in ["missing", "malformed", "header", "oversized", "unsafe_text"] {
            let report = group
                .submit(
                    &CHECK.requirement(),
                    "check",
                    &json!(case).to_string(),
                    TIMEOUT,
                )?
                .wait()?;
            assert!(report.result.is_err(), "accepted {case}");
            report.decision.check_result(false)?;
        }
        assert_eq!(check("instances"), 1);
        for (case, ok) in [("receipt", true), ("failure", false)] {
            let decision: Decision = serde_json::from_value(check(case))?;
            decision.check_result(ok)?;
            if ok {
                assert_eq!(decision, Decision::fulfilled());
            } else {
                assert_eq!(
                    decision.explanation().unwrap().outcome,
                    "No result was produced"
                );
            }
        }
        for n in [7, 17, 26] {
            assert_eq!(call(&group, METER, "sample", json!(n)), n);
        }
        assert_eq!(
            check("oldest"),
            if share { "trust-unit.0" } else { "meter" }
        );
    }
    println!(
        "PASS separate and shared C libraries denied ungranted recursion, transported failed and fulfilled decisions, preserved history on short read"
    );
    Ok(())
}

#[test]
fn schemas_limits_and_reported_choices() -> Result<(), Error> {
    use streaming_host_sdk::interfaces::{MAX_PAYLOAD, extensions::MAX_EVENT};
    let fixture = Fixture::new()?;
    // This probe needs no OS file. The direct-file case lives in the other test.
    fs::write(fixture.path("marker.inc"), "0")?;
    compile(fixture.directory.path(), "contract")?;
    let grant = [
        Operation::publish(&STATUS),
        Operation::read(&STATUS),
        Operation::method(DOUBLE),
        Operation::private_storage()[1].clone(),
        Operation::method(CHECK),
        Operation::method(UNKNOWN),
    ];
    let members = [
        fixture.install("meter", &[], None),
        fixture.install("contract", &grant, None),
    ];
    let review = fixture.review(&members, false);
    let mut config: Value = serde_json::from_slice(&fs::read(&review)?)?;
    let digest = &members[1]["image"]["sha256"];
    for (schema, sample, rejected) in [
        ("integer", json!(-27), Some(json!(1.5))),
        ("boolean", json!(true), Some(json!(1))),
        (
            "string",
            json!("x".repeat(MAX_EVENT - 2)),
            Some(json!(false)),
        ),
        ("json", json!({"flags":[false,7,null]}), None),
    ] {
        config["topics"][0]["schema"] = json!(schema);
        fs::write(&review, serde_json::to_vec(&config)?)?;
        let proposal = inspect("example", &review)?;
        let pin = proposal.receipt().to_owned();
        let group = proposal.launch(&pin)?;
        let check = |value: Value| call(&group, ID, "check", value);
        assert_eq!(check(json!("empty")), ffi::EMPTY);
        assert_eq!(check(json!([sample])), ffi::OK);
        assert_eq!(check(json!("latest")), sample);
        if let Some(bad) = rejected {
            assert_eq!(
                check(json!([bad])),
                ffi::code(InterfaceError::InvalidPayload),
                "{schema}"
            );
        }
        assert_eq!(
            check(json!("event_limit")),
            ffi::code(InterfaceError::LimitExceeded)
        );
        assert_eq!(check(json!("latest")), sample);
        println!(
            "PASS {schema} event empty, approved payload bytes={}, rejected event retained previous snapshot, library={digest}",
            sample.to_string().len()
        );
        if schema != "integer" {
            continue;
        }
        assert_eq!(check(json!("meter")), ffi::OK);
        assert_eq!(
            check(json!("later")),
            ffi::code(InterfaceError::IncompatibleVersion)
        );
        assert_eq!(check(json!("recurse")), ffi::code(InterfaceError::Busy));
        assert_eq!(
            check(json!("unknown")),
            ffi::code(InterfaceError::UnknownOperation)
        );
        assert_eq!(
            check(json!("budget")),
            ffi::code(InterfaceError::LimitExceeded)
        );
        let codes = check(json!("codes"));
        assert_eq!(
            codes,
            json!([
                ffi::ABI,
                ffi::OK,
                ffi::EMPTY,
                ffi::code(InterfaceError::Denied),
                ffi::code(InterfaceError::MissingProvider),
                ffi::code(InterfaceError::IncompatibleVersion),
                ffi::code(InterfaceError::UnknownOperation),
                ffi::code(InterfaceError::InvalidPayload),
                ffi::code(InterfaceError::LimitExceeded),
                ffi::code(InterfaceError::Busy),
                ffi::code(InterfaceError::Unavailable),
                ffi::code(InterfaceError::ProviderFailed),
                1,
                2,
                3,
                4,
                MAX_PAYLOAD,
                MAX_EVENT,
                streaming_host_sdk::state::MAX_VALUE_BYTES
            ])
        );
        println!("PASS isolated C code map agrees with Rust adapter {codes}");
        assert_eq!(
            check(json!("value_limit")),
            ffi::code(InterfaceError::LimitExceeded)
        );
        let max = json!("y".repeat(MAX_PAYLOAD - 2));
        assert_eq!(check(max.clone()), max);
        let large = json!("y".repeat(MAX_PAYLOAD - 1)).to_string();
        assert!(
            group
                .submit(&CHECK.requirement(), "check", &large, TIMEOUT)
                .is_err()
        );
        for (input, expected) in [
            ("fallback", FailureAction::UseFallback),
            ("degraded", FailureAction::Degrade),
        ] {
            let report = group
                .submit(
                    &CHECK.requirement(),
                    "check",
                    &json!(input).to_string(),
                    TIMEOUT,
                )?
                .wait()?;
            assert_eq!(report.result?, "42");
            assert_eq!(
                report.decision.disposition(),
                Disposition::Changed(expected)
            );
            let explanation = report.decision.explanation().unwrap();
            assert_eq!(explanation.reason, "The optional sample expired");
            assert_eq!(explanation.outcome, "The cached sample was used");
            assert!(explanation.audit_id.is_none());
        }
        group.revoke("meter")?;
        assert_eq!(
            check(json!("meter")),
            ffi::code(InterfaceError::Unavailable)
        );
        println!(
            "PASS peer negotiated then unavailable, later version incompatible, recursion busy, unknown method, budget enforced, payload {MAX_PAYLOAD} round trip, oversized input and state refused, fallback and degraded replies preserved"
        );
    }
    Ok(())
}

#[test]
fn typed_calls_preserve_decisions_and_check_lifetime() -> Result<(), Error> {
    const CHOICE: Method<&str, u8> = Method::new(ID, 1, 0, "check");
    const BAD_REPLY: Method<&str, bool> = Method::new(ID, 1, 0, "check");
    let fixture = Fixture::new()?;
    fs::write(fixture.path("marker.inc"), "0")?;
    compile(fixture.directory.path(), "contract")?;
    let members = [
        fixture.install("meter", &[], None),
        fixture.install("contract", &[], None),
    ];
    for shared in [false, true] {
        let group = fixture.launch(&members, shared)?;
        let mut first = group.submit_method(CHOICE, &"fallback", TIMEOUT)?;
        let second = group.submit_method(CHOICE, &"degraded", TIMEOUT)?;
        let first_reply = loop {
            if let Some(reply) = first.try_take() {
                break reply?;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(first.try_take().is_none());
        for (reply, action) in [
            (first_reply, FailureAction::UseFallback),
            (second.wait()?, FailureAction::Degrade),
        ] {
            assert_eq!(reply.result?, 42);
            assert_eq!(reply.decision.disposition(), Disposition::Changed(action));
            assert_eq!(
                reply.decision.explanation().unwrap().reason,
                "The optional sample expired"
            );
        }

        // A provider's reported failure and a caller-side schema error are distinct.
        let failed = group.submit_method(DOUBLE, &101, TIMEOUT)?.wait()?;
        assert!(failed.result.is_err());
        failed.decision.check_result(false)?;
        assert_eq!(
            failed.decision.explanation().unwrap().outcome,
            "No result was produced"
        );
        assert!(matches!(
            group.submit_method(BAD_REPLY, &"fallback", TIMEOUT)?.wait(),
            Err(InterfaceError::InvalidPayload)
        ));
        group.submit_method(CHOICE, &"instances", TIMEOUT)?.cancel();
        let pending = group.submit_method(CHOICE, &"instances", TIMEOUT)?;
        group.revoke("contract")?;
        assert!(matches!(pending.wait(), Err(InterfaceError::Unavailable)));
        assert!(group.submit_method(CHOICE, &"instances", TIMEOUT).is_err());
        println!(
            "PASS typed wait, poll, decision, schema, cancellation and revocation shared={shared}"
        );
    }
    Ok(())
}
