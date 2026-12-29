use super::*;

#[test]
fn metadata_rejects_provider_configuration_and_controls() {
    for config in [
        value!({"protocol_caller":client::CALLER}),
        value!({"steam":"default"}),
        value!({"diagnostics":true}),
        value!({"steam":null}),
        value!([]),
    ] {
        assert!(open(&json(config).unwrap(), None).is_err());
    }
    assert!(open(b"{}", Some(Peer::new(|_, _| panic!("peer invoked")))).is_err());
    let mut metadata = open(b"{}", None).unwrap();
    let contract = crate::contract("libraries").unwrap();
    let methods = contract
        .lines()
        .map(|l| l.split_once('\t').unwrap().0)
        .collect::<Vec<_>>();
    assert_eq!(methods.len(), 14); // Open plus the 13 pure projections.
    for op in [
        "remote.dispatch",
        "remote.control",
        "remote.catalog",
        "apollo.dispatch",
        "steam.default_roots",
        "steam.scan",
        "steam.discover",
        "steam.artwork",
        "steam.launch_command",
    ] {
        assert!(!methods.contains(&op), "{op}");
        assert_eq!(
            metadata.call(op, b"").unwrap_err().code,
            Error::unsupported().code
        );
    }
    assert!(metadata.share("host_input").is_err());
    for op in ["remote.descriptor", "apollo.descriptor"] {
        assert!(methods.contains(&op));
        let descriptor: Descriptor = parse(&metadata.call(op, b"").unwrap()).unwrap();
        descriptor.validate().unwrap();
        assert_eq!(descriptor.id, client::INTERFACE);
    }
    assert_eq!(metadata.call("apollo.special", b"42").unwrap(), b"false");
    assert_eq!(
        metadata
            .call("remote.reserved_title", br#""Remote Input""#)
            .unwrap(),
        b"true"
    );
}
