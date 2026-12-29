//! Signed runs use the SDK's actual package selector, service grants and
//! completion channel. Worker hints choose fixture behavior only. The owner
//! authenticates every package, approval and caller independently.
use super::{Endpoint, Result, bytes, json, parse, peer, publish, services};
use streaming_host_sdk::{
    logging::worker::logger,
    privileges::{EffectiveGrants, Level},
};

pub(super) fn start() -> Option<Result<()>> {
    let grants = EffectiveGrants::from_env().unwrap()?;
    assert_eq!(grants.level(), Level::User);
    // Direct fixture roles use revision 1. All signed deployments are the
    // independently confirmed second revision of a fresh test database.
    if grants.revision() == 1 {
        return None;
    }
    assert_eq!(grants.revision(), 2);
    if grants.allows("streaming.worker", 1, "observe") {
        assert_eq!(grants.operations().len(), 1);
        return Some(observer());
    }
    if grants.allows("streaming.catalog", 1, "list") {
        assert_eq!(grants.operations().len(), 5);
        assert!(grants.allows("example.math", 1, "inc"));
        assert!(!grants.allows("example.math", 1, "skip"));
        return Some(consumer());
    }
    assert!(grants.operations().is_empty());
    Some(publish(b'D'))
}

fn observer() -> Result<()> {
    let before = std::sync::Mutex::new(false);
    let mut channel = Endpoint::open_with("interfaces", b"{}", move |name, payload| {
        let result = peer(name, payload)?;
        if name == "observer.observe" {
            let event = parse(payload);
            let mut pending = before.lock().unwrap();
            if event["event"]["stage"] == "before" {
                assert!(!std::mem::replace(&mut *pending, true));
            } else {
                assert!(std::mem::take(&mut *pending));
                logger().info("observed attempt 7 with no frame").unwrap();
            }
        }
        Ok(result)
    })?;
    channel.call("observer.serve", b"")?;
    channel.close()
}

fn consumer() -> Result<()> {
    let mut worker = Endpoint::open_with("state", br#"{"channel":"worker"}"#, |name, _| {
        assert_eq!(name, "worker.run");
        let records = services(true)?;
        assert_eq!(records[0]["Ok"].as_array().unwrap().len(), 3);
        assert_eq!(records[1].as_array().unwrap().len(), 4);
        for (record, id) in records[1].as_array().unwrap().iter().zip([
            "example.math",
            "streaming.catalog",
            "streaming.events",
            "streaming.hooks",
        ]) {
            assert_eq!(record["Ok"]["id"], id);
        }
        assert_eq!(records[1][0]["Ok"]["operations"], json!(["inc"]));
        assert_eq!(records[2], json!({"Ok":true}));
        for (record, value) in [(3, 27), (4, 38)] {
            let answer = &records[record]["Ok"][0]["reply"]["Ok"];
            assert_eq!(answer["decision"]["disposition"], "Fulfilled");
            assert_eq!(answer["result"]["Ok"], value);
        }
        assert_eq!(records[5]["Ok"], 3);
        assert_eq!(records[6]["Ok"], 4);
        assert_eq!(records[7]["Ok"]["payload"], 99);
        assert!(
            records[7]["Ok"]["publisher"]
                .as_str()
                .unwrap()
                .ends_with(":fixture.consumer")
        );
        assert_eq!(records[8]["result"]["Ok"]["missed"], 1);
        assert_eq!(records[9], json!({"after":4,"result":{"Ok":null}}));
        Ok(bytes(
            json!({"result":true,"decision":{"disposition":"Fulfilled"}}),
        ))
    })?;
    assert_eq!(parse(&worker.call("worker.run", b"")?)["result"], true);
    worker.close()
}
