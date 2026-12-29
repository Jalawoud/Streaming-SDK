//! A separately installed native provider can use one reviewed pure function.
//! No management entry, private state or data grant travels with the port.
use super::*;
use streaming_plugin_groups::MessageIdentity;

fn identity() -> MessageIdentity {
    MessageIdentity {
        id: "example.control".into(),
        contract: "session-hooks/1".into(),
        release: Some("1.0.0".into()),
        image_sha256: [0x7a; 32],
        activation: 9,
    }
}

fn reviewed(packages: &Fixture) -> Result<(PathBuf, Value), Error> {
    let meter = packages.install("meter", &[], None);
    let path = packages.review(&[meter], false);
    let mut review: Value = serde_json::from_slice(&fs::read(&path)?)?;
    review["message_ports"] = json!([{
        "id":identity().id, "contract":identity().contract, "release":"1.0.0",
        "image_sha256":"7a".repeat(32), "interface":METER,
        "major":1, "min_minor":1, "method":"double"
    }]);
    fs::write(&path, serde_json::to_vec(&review)?)?;
    Ok((path, review))
}

#[test]
fn authenticated_control_messages_are_scoped_and_revocable() -> Result<(), Error> {
    let packages = Fixture::new()?;
    let (path, _) = reviewed(&packages)?;
    let proposal = inspect("example", &path)?;
    let receipt = proposal.receipt().to_owned();
    let group = proposal.launch(&receipt)?;
    assert!(matches!(
        group.call(DOUBLE, &3, TIMEOUT),
        Err(InterfaceError::Denied)
    ));
    for wrong in [
        MessageIdentity {
            activation: 0,
            ..identity()
        },
        MessageIdentity {
            release: None,
            ..identity()
        },
        MessageIdentity {
            release: Some("1.0.1".into()),
            ..identity()
        },
        MessageIdentity {
            id: "different.source".into(),
            ..identity()
        },
        MessageIdentity {
            contract: "other/1".into(),
            ..identity()
        },
        MessageIdentity {
            image_sha256: [1; 32],
            ..identity()
        },
    ] {
        assert!(matches!(
            group.message_port(wrong),
            Err(InterfaceError::Denied)
        ));
    }
    let port = group.message_port(identity())?;
    assert_eq!(port.identity(), &identity());
    assert_eq!(port.descriptor(), (METER, 1, 1, "double"));
    assert!(group.message_port(identity()).is_err());
    assert!(
        group
            .message_port(MessageIdentity {
                activation: 10,
                ..identity()
            })
            .is_err()
    );
    assert!(matches!(
        port.submit("?", TIMEOUT),
        Err(InterfaceError::InvalidPayload)
    ));
    assert!(matches!(
        port.submit(&"1".repeat(8193), TIMEOUT),
        Err(InterfaceError::LimitExceeded)
    ));
    assert!(port.submit("4", Duration::ZERO).is_err());
    assert!(
        port.submit("4", TIMEOUT + Duration::from_millis(1))
            .is_err()
    );
    port.submit("9", TIMEOUT)?.cancel();
    assert_eq!(port.submit("21", TIMEOUT)?.wait()?.result?, "42");
    let late = port.submit("22", TIMEOUT)?;
    port.revoke();
    assert!(late.wait().is_err());
    assert!(!port.active());
    assert!(port.submit("23", TIMEOUT).is_err());
    assert!(group.message_port(identity()).is_err());
    drop(group);
    let fresh = inspect("example", &path)?.launch(&receipt)?;
    let next = fresh.message_port(MessageIdentity {
        activation: 10,
        ..identity()
    })?;
    assert_eq!(next.submit("12", TIMEOUT)?.wait()?.result?, "24");
    assert!(!port.active());
    let queued = next.submit("15", TIMEOUT)?;
    drop(fresh);
    assert!(queued.wait().is_err());
    assert!(!next.active());
    assert!(next.submit("42", TIMEOUT).is_err());
    Ok(())
}

#[test]
fn message_port_requires_one_exclusive_unprivileged_target() -> Result<(), Error> {
    let packages = Fixture::new()?;
    let (path, review) = reviewed(&packages)?;
    let mut mutants = Vec::new();
    for (key, val) in [
        ("method", json!("unknown")),
        ("major", json!(2)),
        ("min_minor", json!(2)),
        ("image_sha256", json!("xx".repeat(32))),
        ("id", json!("meter")),
        ("id", json!("application")),
        ("contract", json!("session-hooks")),
    ] {
        let mut v = review.clone();
        v["message_ports"][0][key] = val;
        mutants.push(v);
    }
    for (key, val) in [
        ("data", json!({"receive_file_data":true})),
        ("data", json!({"send_file_data":true})),
        ("approved", json!([Operation::private_storage()[1]])),
        ("approved", json!([Operation::publish(&STATUS)])),
    ] {
        let mut v = review.clone();
        v["installations"][0][key] = val;
        mutants.push(v);
    }
    let mut duplicate = review.clone();
    duplicate["message_ports"]
        .as_array_mut()
        .unwrap()
        .push(review["message_ports"][0].clone());
    mutants.push(duplicate);
    let mut communicates = review.clone();
    communicates["installations"]
        .as_array_mut()
        .unwrap()
        .push(packages.install("panel", &[Operation::method(DOUBLE)], None));
    mutants.push(communicates);
    let mut shares = review.clone();
    shares["installations"]
        .as_array_mut()
        .unwrap()
        .push(packages.install("panel", &[], None));
    shares["share_memory_data_and_failure"] = json!([["meter", "panel"]]);
    mutants.push(shares);
    let mut publishes = review.clone();
    publishes["topics"][0] =
        json!({"name":"example.status", "schema":"boolean", "capacity":1, "active":"meter"});
    mutants.push(publishes);
    for v in mutants {
        fs::write(&path, serde_json::to_vec(&v)?)?;
        assert!(
            inspect("example", &path).is_err(),
            "unexpected approval {v}"
        );
    }
    Ok(())
}
