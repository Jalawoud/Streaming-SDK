use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn call(ep: &mut dyn Endpoint, name: &str, arg: Value) -> Value {
    parse(&ep.call(name, &json(arg).unwrap()).unwrap()).unwrap()
}

fn descriptor() -> Value {
    object!({"owner":"owner.video","descriptor":{"id":"example.video","major":1,"minor":0,"operations":["bitrate"]}})
}
fn grant() -> Value {
    object!({"interface":"example.video","major":1,"operation":"bitrate"})
}
fn bitrate() -> Value {
    object!({"interface":{"id":"example.video","major":1,"min_minor":0},"operation":"bitrate","input":21})
}
fn provider(count: Arc<AtomicUsize>) -> Peer {
    Peer::new(move |method, b| {
        let v: Value = parse(b)?;
        assert_eq!(method, "provider.call");
        assert_eq!(v["caller"], "builtin:stream");
        assert_eq!(v["owner"], "owner.video");
        assert_eq!(v["interface"], "example.video");
        assert_eq!(v["operation"], "bitrate");
        count.fetch_add(1, Ordering::SeqCst);
        if v["input"] == 0 {
            return json(object!({"result":{"Ok":9}}));
        }
        json(
            object!({"result":{"Ok":v["input"].as_i64().unwrap()*2},"decision":{"disposition":"Fulfilled"}}),
        )
    })
}

#[test]
fn builtins_grants_and_outcome_recovery() {
    let count = Arc::new(AtomicUsize::new(0));
    let mut denied = open(
        &json(object!({"caller":"stream","builtins":[descriptor()]})).unwrap(),
        Some(provider(count.clone())),
    )
    .unwrap();
    assert!(
        call(&mut *denied, "service.call", bitrate())
            .get("Err")
            .is_some()
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let grants = object!([grant(),{"interface":"vibeshine.hooks","major":1,"operation":"compute"}]);
    let mut ep = open(
        &json(object!({"caller":"stream","grants":grants})).unwrap(),
        Some(provider(count.clone())),
    )
    .unwrap();
    let ep = &mut *ep;
    call(ep, "builtin", descriptor());
    call(
        ep,
        "hook",
        object!({"name":"compute","timeout_ms":500,"participants":[grant()]}),
    );
    assert_eq!(
        call(ep, "owner", object!(["example.video", 1])),
        "builtin:owner.video"
    );
    assert_eq!(call(ep, "hook_grants", object!("compute"))[1], grant());
    let mut missing = bitrate();
    missing["input"] = object!(0);
    assert!(call(ep, "service.call", missing).get("Err").is_some());
    assert_eq!(call(ep, "service.call", bitrate()), object!({"Ok":42}));
    let hook = call(
        ep,
        "service.hook.chain",
        object!({"name":"compute","input":4}),
    );
    assert_eq!(hook["Ok"][0]["reply"]["Ok"]["result"]["Ok"], 8, "{hook}");
    assert_eq!(count.load(Ordering::SeqCst), 3);
    assert!(
        ep.call("topic", br#"{"name":"late","capacity":1}"#)
            .is_err()
    );
}
#[test]
fn topic_sequence_and_monitor() {
    let grants = object!([
        {"interface":"vibeshine.events","major":1,"operation":"publish.score"},
        {"interface":"vibeshine.events","major":1,"operation":"read.score"},
        {"interface":"vibeshine.session","major":1,"operation":"current"}
    ]);
    let mut ep = open(
        &json(object!({"caller":"stream","grants":grants})).unwrap(),
        None,
    )
    .unwrap();
    let ep = &mut *ep;
    call(ep, "topic", object!({"name":"score","capacity":1}));
    call(ep, "monitor", Value::Null);
    let event = object!({"phase":"preparing","stream":{"session_id":1,"generation":3,"resuming":false,
        "app_id":1,"width":1280,"height":720,"fps":60,"bitrate_bps":4000000,
        "codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":false,
        "audio_duration_ms":5,"controller":false,"haptics_pcm":false}});
    call(ep, "record", event.clone());
    assert_eq!(call(ep, "snapshot", Value::Null)["active"], event);
    assert_eq!(
        call(
            ep,
            "service.call",
            object!({"interface":{"id":"vibeshine.session","major":1,"min_minor":0},"operation":"current"})
        )["Ok"]["active"],
        event
    );
    for n in [1, 2] {
        assert_eq!(
            call(
                ep,
                "service.topic.publish",
                object!({"name":"score","input":n})
            ),
            object!({"Ok":n})
        );
    }
    let latest = call(ep, "service.topic.latest", object!({"name":"score"}));
    assert_eq!(latest["Ok"]["payload"], 2);
    assert_eq!(latest["Ok"]["publisher"], "builtin:stream");
}
#[test]
fn pinned_graph_confines_builtin_route() {
    let root = tempfile::tempdir().unwrap();
    let graph = root.path().join("graph.json");
    std::fs::write(
        &graph,
        br#"{"providers":[{"interface":"example.video","major":1,"builtin":"owner.video"}]}"#,
    )
    .unwrap();
    let config=json(object!({"database":root.path().join("plugins.db"),"graph":graph,"caller":"stream","grants":[grant()],"builtins":[descriptor()]})).unwrap();
    let mut ep = open(&config, Some(provider(Arc::default()))).unwrap();
    assert!(ep.call("monitor", b"").is_err());
    assert_eq!(
        call(&mut *ep, "service.call", bitrate()),
        object!({"Ok":42})
    );
    drop(ep);
    std::fs::write(
        graph,
        br#"{"providers":[{"interface":"example.other","major":1,"builtin":"owner.video"}]}"#,
    )
    .unwrap();
    assert!(open(&config, Some(provider(Arc::default()))).is_err());
}
