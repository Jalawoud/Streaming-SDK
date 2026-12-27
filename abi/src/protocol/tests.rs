use super::*;
use serde_json::json as value;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

fn run(api: &mut dyn Endpoint, method: &str, input: Value) -> Value {
    parse(&api.call(method, &json(input).unwrap()).unwrap()).unwrap()
}
fn invoke(api: &mut dyn Endpoint, operation: &str, input: Value) -> Value {
    run(
        api,
        "dispatch",
        value!({"caller":client::CALLER,"operation":operation,"payload":input}),
    )
}

#[test]
fn real_protocol_router_and_artwork_paging() {
    let mut api = open(
        br#"{"manifest":{"query":["theme"]},"artwork":{"3":[12,13,14]}}"#,
        None,
    )
    .unwrap();
    let api = api.as_mut();
    let desc = run(api, "descriptor", Value::Null);
    assert_eq!(desc["id"], client::INTERFACE);
    assert_eq!(desc["major"], client::MAJOR);
    assert_eq!(
        desc["operations"].as_array().unwrap().len(),
        METHODS.len() + 3
    );
    let manifest = invoke(api, "describe", Value::Null);
    assert_eq!(manifest["result"]["Ok"]["query"], value!(["theme"]));
    assert_eq!(invoke(api, "validate", value!({}))["result"]["Ok"], true);
    assert_eq!(
        invoke(api, "artwork", value!({"id":3,"offset":1}))["result"]["Ok"],
        value!([13, 14])
    );
    assert_eq!(
        invoke(api, "artwork", value!({"id":3,"offset":9}))["result"]["Ok"],
        value!([])
    );
    assert!(api.call("publish", b"").is_err());
}

#[test]
fn listener_checks_caller_and_stage_and_requires_disposition() {
    let calls = Arc::new(AtomicUsize::default());
    let count = calls.clone();
    let peer = Peer::new(move |method, bytes| {
        assert_eq!(method, "event");
        assert_eq!(parse::<hooks::Event>(bytes)?.request_id, 17);
        if count.fetch_add(1, Ordering::SeqCst) == 0 {
            return json(value!({"result":{}}));
        }
        json(Completion {
            result: hooks::Advice {
                require: vec![hooks::Requirement::Encrypted],
            },
            decision: Decision::fulfilled(),
        })
    });
    let mut api = open(
        br#"{"listener":{"interface":"sample.check","stages":["before_auth"]}}"#,
        Some(peer),
    )
    .unwrap();
    let api = api.as_mut();
    assert_eq!(run(api, "descriptor", Value::Null)["id"], "sample.check");
    let mut event = value!({"request_id":17,"stage":"before_auth","operation":"server.discover","encrypted":false,"connected":false});
    let method = hooks::BEFORE_AUTH.name();
    let denied = run(
        api,
        "dispatch",
        value!({"caller":"other","operation":method,"payload":event}),
    );
    assert_eq!(denied["result"]["Err"], "ProviderFailed");
    event["stage"] = value!("after_auth");
    assert_eq!(
        invoke(api, method, event.clone())["result"]["Err"],
        "ProviderFailed"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    event["stage"] = value!("before_auth");
    let bad = invoke(api, method, event.clone());
    assert_eq!(bad["result"]["Err"], "ProviderFailed");
    assert_eq!(bad["decision"]["disposition"]["Changed"], "FailOperation");
    let valid = invoke(api, method, event);
    assert_eq!(valid["result"]["Ok"]["require"], value!(["encrypted"]));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn preserve_datagram_metadata_and_do_not_repeat_an_action() {
    let calls = Arc::new(AtomicUsize::default());
    let count = calls.clone();
    let peer = Peer::new(move |method, bytes| {
        assert_eq!(method, "action");
        assert_eq!(count.fetch_add(1, Ordering::SeqCst), 0);
        let request: Value = parse(bytes)?;
        assert_eq!(request["datagrams"][0]["sequence"], 141);
        assert_eq!(request["datagrams"][0]["end_ns"], 555);
        assert_eq!(request["body"], value!([]));
        json(Completion {
            result: client::Action::Idle,
            decision: Decision::fulfilled(),
        })
    });
    let mut api = open(br#"{"callbacks":["action"]}"#, Some(peer)).unwrap();
    let frame = client::FrameSent {
        index: 1,
        rtp_timestamp: 0,
        first_sequence: 141,
        last_sequence: 141,
    };
    let packet = value!({"sequence":141,"udp_bytes":819,"keyframe":true,"repair":false,"begin_ns":420,"end_ns":555});
    let body = run(
        api.as_mut(),
        "frame.encode_datagrams",
        value!([frame, [packet]]),
    );
    let request = client::ActionRequest {
        frame: Some(frame),
        connection: Some("c".into()),
        control: true,
        size: body.as_array().unwrap().len(),
        body: serde_json::from_value(body).unwrap(),
        ..Default::default()
    };
    let result = invoke(api.as_mut(), "action", value!(request));
    assert_eq!(result["result"]["Ok"], value!(client::Action::Idle));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn exact_grants_precede_service_availability_and_dispatch() {
    let calls = Arc::new(AtomicUsize::default());
    let count = calls.clone();
    let peer = Peer::new(move |method, input| {
        count.fetch_add(1, Ordering::SeqCst);
        match method {
            "available" => json(parse::<String>(input)? == "read"),
            "invoke" => json(Completion {
                result: Ok::<_, ()>("hi"),
                decision: Decision::fulfilled(),
            }),
            _ => panic!("unexpected call"),
        }
    });
    let mut api = open(br#"{"service":{"id":"sample.data","major":1,"minor":0,"operations":["read","edit"]},"grants":[{"owner":"trusted","operations":["read"]}],"dynamic_availability":true}"#,Some(peer)).unwrap();
    let mut input = value!({"caller":"trusted","operation":"edit","interface":{"id":"sample.data","major":1,"min_minor":0},"device_handle":"d"});
    assert!(api.call("respond", &json(&input).unwrap()).is_err());
    input["operation"] = value!("read");
    input["interface"]["major"] = value!(2);
    assert!(api.call("respond", &json(&input).unwrap()).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    input["interface"]["major"] = value!(1);
    assert_eq!(
        run(api.as_mut(), "respond", input)["result"]["Ok"]["body"],
        value!(b"hi")
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn sdk_path_and_grant_helpers() {
    let mut api = open(b"{}", None).unwrap();
    let api = api.as_mut();
    assert_eq!(
        run(
            api,
            "source.parameters",
            value!([{"get":"/art/{id}"},{"get":"/art/10"}])
        ),
        value!({"id":"10"})
    );
    assert_eq!(
        run(
            api,
            "source.parameters",
            value!([{"get":"/art/{id}"},{"get":"/art/%2F"}])
        ),
        Value::Null
    );
    let policy = value!({"rules":[{"operation":"view","field":"flags","require":{"all_bits":3}}]});
    assert_eq!(
        run(api, "device.permits", value!([policy,"view",{"flags":1}])),
        false
    );
    assert_eq!(
        run(api, "device.permits", value!([policy,"view",{"flags":7}])),
        true
    );
}

#[test]
fn missing_explanation_is_rejected_and_recovery_preserves_the_audit() {
    let count = AtomicUsize::default();
    let peer = Peer::new(move |_, _| {
        let decision = if count.fetch_add(1, Ordering::SeqCst) == 0 {
            Decision::fulfilled()
        } else {
            Decision::with_explanation(
                Warning::new(
                    "Action declined",
                    "No matching entry",
                    "This lookup is unavailable",
                )
                .for_operation("action", FailureAction::Degrade)
                .with_audit_id(73),
            )
        };
        json(Completion {
            result: client::Action::Unavailable,
            decision,
        })
    });
    let provider = Foreign {
        manifest: Default::default(),
        artwork: Default::default(),
        callbacks: BTreeSet::from(["action".into()]),
        peer: Some(peer),
    };
    let mut router = worker::router(provider).unwrap();
    let scope = ProviderScope::new(Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())));
    let mut call = || {
        Completion::run(|d| {
            dispatch(
                &mut router,
                wire::Invocation {
                    caller: client::CALLER.to_owned(),
                    operation: "action".into(),
                    payload: serde_json::to_string(&client::ActionRequest::default()).unwrap(),
                },
                d,
                &scope.context(),
            )
        })
    };
    let first = call();
    assert!(first.result.is_err());
    first.decision.check_result(false).unwrap();
    let second = call();
    assert_eq!(
        second.result.unwrap(),
        serde_json::to_string(&client::Action::Unavailable).unwrap()
    );
    second.decision.check_result(true).unwrap();
    assert_eq!(second.decision.explanation().unwrap().audit_id, Some(73));
}

#[test]
fn local_and_worker_operations_agree_on_unsegmented_inputs() {
    let launch = value!({
        "app":client::Entry::default(),"preferences":client::AppPreferences::default(),
        "attributes":{},"device":client::DevicePreferences::default(),
        "requested":{"width":1920,"height":1080,"refresh_millihz":60000},
        "hdr":false,"local_audio":true,"active":true,"fields":{},"context":{},
    });
    let update = value!({
        "event":{"phase":"preparing","stream":{
            "session_id":7,"generation":8,"resuming":false,"app_id":15,"width":1920,
            "height":1080,"fps":60,"bitrate_bps":20000000,"codec":"H264","bit_depth":"Eight",
            "chroma":"Yuv420","hdr_requested":false,"audio":true,"audio_duration_ms":5,
            "controller":false,"haptics_pcm":false}},
        "connection":"c","channels":[],"negotiated":{},"context":{},
    });
    let event = value!({"request_id":1,"stage":"before_launch","operation":"application.launch","encrypted":true,"connected":false});
    let mut api = open(br#"{"artwork":{"7":[8,9]}}"#, None).unwrap();
    for (name, payload) in [
        ("describe", Value::Null),
        ("artwork", value!({"id":7,"offset":0})),
        ("event", event),
        ("interpret", value!(client::Request::default())),
        ("action", value!(client::ActionRequest::default())),
        ("validate", value!({})),
        ("discovery", value!(client::DiscoveryFacts::default())),
        ("page", value!(client::Page::default())),
        ("menu", value!(client::SessionFacts::default())),
        ("plan", launch),
        ("stream", update),
    ] {
        let input = value!({"caller":client::CALLER,"operation":name,"payload":payload});
        let local = run(api.as_mut(), "run", input.clone());
        assert_eq!(local["decision"]["disposition"], "Fulfilled", "{name}");
        assert_eq!(local, run(api.as_mut(), "dispatch", input), "{name}");
    }
}

#[test]
fn local_large_action_preserves_callback_scope_and_rejects_bad_input_before_invoking() {
    let calls = Arc::new(AtomicUsize::default());
    let seen = calls.clone();
    let peer = Peer::new(move |name, bytes| {
        assert_eq!(name, "action");
        seen.fetch_add(1, Ordering::SeqCst);
        let request: client::ActionRequest = parse(bytes)?;
        assert_eq!(request.body.len(), host::interfaces::MAX_PAYLOAD + 1);
        assert_eq!(request.body[123], 0x65);
        assert!(service("unexpected", b"").is_err());
        assert!(service("diagnostic", br#"{"level":"Info","message":""}"#).is_err());
        service(
            "diagnostic",
            br#"{"level":"Info","message":"Action observed"}"#,
        )?;
        json(Completion {
            result: client::Action::Reply("large".into()),
            decision: Decision::fulfilled(),
        })
    });
    let mut api = open(br#"{"callbacks":["action"]}"#, Some(peer)).unwrap();
    let size = host::interfaces::MAX_PAYLOAD + 1;
    let req = client::ActionRequest {
        body: vec![0x65; size],
        size,
        ..Default::default()
    };
    let mut input = value!({"caller":"other","operation":"action","payload":req});
    assert!(api.call("run", &json(&input).unwrap()).is_err());
    input["caller"] = value!(client::CALLER);
    input["payload"]["size"] = value!(0);
    assert!(api.call("run", &json(&input).unwrap()).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    input["payload"]["size"] = value!(size);
    let reply = run(api.as_mut(), "run", input);
    assert_eq!(
        reply["result"]["Ok"],
        value!(client::Action::Reply("large".into()))
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(service("diagnostic", br#"{"level":"Info","message":"late"}"#).is_err());
}

#[test]
fn local_operation_never_exposes_failed_provider_placeholder() {
    let calls = AtomicUsize::default();
    let peer = Peer::new(move |name, _| {
        assert_eq!(name, "validate");
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(Error::failed("unavailable"));
        }
        json(Completion {
            result: false,
            decision: Decision::fulfilled(),
        })
    });
    let mut api = open(br#"{"callbacks":["validate"]}"#, Some(peer)).unwrap();
    let input = value!({"caller":client::CALLER,"operation":"validate","payload":{}});
    let failure = run(api.as_mut(), "run", input.clone());
    assert_eq!(failure["result"], value!({"Err":"ProviderFailed"}));
    assert_eq!(
        failure["decision"]["disposition"]["Changed"],
        "FailOperation"
    );
    assert_eq!(
        run(api.as_mut(), "run", input)["result"],
        value!({"Ok":false})
    );
}
