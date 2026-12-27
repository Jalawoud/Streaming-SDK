use std::sync::Arc;
use streaming_sdk::{Endpoint, Error, abi_version, catalog, sys::*};

#[test]
fn roundtrip_and_close() {
    assert_eq!(abi_version(), STREAMING_ABI_V1);
    let mut endpoint = Endpoint::open(catalog::DOMAIN_BRIDGE, b"").unwrap();
    for input in [b"".as_slice(), &[0, 255, 42], &[7; 65536]] {
        assert_eq!(
            endpoint.call(catalog::METHOD_BRIDGE_ECHO, input).unwrap(),
            input
        );
    }
    let error = endpoint.call("echo\0suffix", &[]).unwrap_err();
    assert_eq!(error.code, STREAMING_UNSUPPORTED as i32);
    assert!(!error.message.is_empty());
    endpoint.close().unwrap();
    endpoint.close().unwrap();
    assert_eq!(
        endpoint.call("echo", b"x").unwrap_err().code,
        STREAMING_INVALID as i32
    );
}

#[test]
fn retained_peer_and_failure_recovery() {
    let token = Arc::new(());
    let weak = Arc::downgrade(&token);
    let mut endpoint = Endpoint::open_with("bridge", b"{}", move |method, input| {
        let _keep = &token;
        assert_eq!(method, "invoke");
        match input {
            b"reject" => Err(Error::new(65, "denied µ")),
            b"panic" => panic!("user callback"),
            _ => Ok(input.iter().copied().rev().collect()),
        }
    })
    .unwrap();
    assert!(weak.upgrade().is_some());
    assert_eq!(
        endpoint.call("invoke", b"reject").unwrap_err(),
        Error::new(65, "denied µ")
    );
    assert_eq!(
        endpoint.call("invoke", b"panic").unwrap_err().code,
        STREAMING_PANIC as i32
    );
    assert_eq!(
        endpoint.call("invoke", &[0, 255, 42]).unwrap(),
        [42, 255, 0]
    );
    drop(endpoint);
    assert!(weak.upgrade().is_none());
}

#[test]
fn failed_open_drops_peer() {
    let token = Arc::new(());
    let weak = Arc::downgrade(&token);
    let err = Endpoint::open_with("unknown-domain", b"", move |_, _| {
        let _keep = &token;
        Ok(Vec::new())
    })
    .unwrap_err();
    assert_eq!(err.code, STREAMING_UNSUPPORTED as i32);
    assert!(weak.upgrade().is_none());
}

#[cfg(feature = "json")]
#[test]
fn domain_discovery() {
    let mut endpoint = Endpoint::open("bridge", b"{}").unwrap();
    let domains: Vec<String> = endpoint.call_json_empty("domains").unwrap();
    assert!(domains.iter().any(|s| s == "bridge"));
}

#[cfg(feature = "json")]
#[test]
fn empty_request_and_json_null_are_distinct() {
    let mut endpoint = Endpoint::open_with("bridge", b"", |_, input| {
        Ok(serde_json::to_vec(input).unwrap())
    })
    .unwrap();
    let empty: Vec<u8> = endpoint.call_json_empty("invoke").unwrap();
    let null: Vec<u8> = endpoint.call_json("invoke", &()).unwrap();
    assert!(empty.is_empty());
    assert_eq!(null, b"null");
    assert_eq!(
        endpoint.call_json_empty::<()>("echo").unwrap_err().code,
        STREAMING_FAILED as i32
    );
    assert_eq!(
        endpoint.call_json_empty::<()>("unknown").unwrap_err().code,
        STREAMING_UNSUPPORTED as i32
    );
}

#[test]
fn retained_endpoint_cannot_invoke_borrowed_visitor_after_return_or_panic() {
    use streaming_sdk::scoped::with_peer;

    let mut visited = Vec::new();
    let mut kept = with_peer(
        |_, input| {
            visited.extend_from_slice(input);
            Ok(input.to_vec())
        },
        |peer| {
            let mut endpoint = Endpoint::open_with("bridge", b"", peer).unwrap();
            assert_eq!(endpoint.call("invoke", b"live").unwrap(), b"live");
            endpoint
        },
    );
    assert_eq!(visited, b"live");
    drop(visited);
    assert_eq!(
        kept.call("invoke", b"expired").unwrap_err().code,
        STREAMING_BUSY as i32
    );
    assert_eq!(kept.call("echo", b"live").unwrap(), b"live");

    with_peer(
        |_, _| panic!("visitor"),
        |peer| {
            let mut endpoint = Endpoint::open_with("bridge", b"", peer).unwrap();
            assert_eq!(
                endpoint.call("invoke", b"panic").unwrap_err().code,
                STREAMING_PANIC as i32
            );
            assert_eq!(
                endpoint.call("invoke", b"revoked").unwrap_err().code,
                STREAMING_BUSY as i32
            );
        },
    );
}
