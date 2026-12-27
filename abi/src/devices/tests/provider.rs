use super::*;
use host::{
    logging::{FailureAction, Warning},
    outcome::{
        Decision,
        contract::{self, Effect, Scenario},
    },
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[test]
fn host_approval_is_bound_to_each_operation_and_rechecked() {
    let config = br#"{"source":"usbip"}"#;
    let event = br#"{"GamepadArrival":{"pad":0}}"#;
    assert!(open(br#"{"allow":true}"#, None).is_err());
    for peer in [
        None,
        Some(Peer::new(|_, _| json(true))),
        Some(Peer::new(|_, _| {
            json(object!({"allow":true,"operation":"pad.open"}))
        })),
        Some(Peer::new(|_, bytes| Ok(bytes.to_vec()))),
    ] {
        assert!(
            open(b"{}", peer)
                .unwrap()
                .call("provider.open", config)
                .is_err()
        );
    }
    let peer = Peer::new(|method, data| {
        assert_eq!(method, "devices.authorize");
        let query: Value = parse(data)?;
        if query["operation"] == "provider.open" {
            return authorize(data);
        }
        assert_eq!(query["target"]["source"], "usbip");
        assert_eq!(query["request"]["GamepadArrival"]["pad"], 0);
        json(object!({"allow":false,"operation":"provider.apply"}))
    });
    let mut api = open(b"{}", Some(peer)).unwrap();
    api.call("provider.open", config).unwrap();
    assert!(api.call("provider.apply", event).is_err());
    assert!(
        api.call("provider.apply", br#"{"GamepadArrival":{"pad":17}}"#)
            .is_err()
    );
    assert!(
        api.call("provider.apply", br#"{"GamepadArrival":{"pad":0,"pad":1}}"#)
            .is_err()
    );
    api.call("provider.close", &[]).unwrap();
}

#[test]
fn receiver_feedback_and_pcm_expire_on_disconnect_and_reconnect() {
    let attached = Arc::new(Mutex::new(Vec::<Value>::new()));
    let closed = Arc::new(Mutex::new(Vec::<Value>::new()));
    let receiver = attached.clone();
    let retired = closed.clone();
    let peer = Peer::new(move |method, data| match method {
        "devices.authorize" => authorize(data),
        "devices.attach" => {
            receiver.lock().unwrap().push(parse(data)?);
            json(true)
        }
        "devices.finished" => json(false),
        "devices.close" => {
            retired.lock().unwrap().push(parse(data)?);
            Ok(vec![])
        }
        _ => Err(Error::unsupported()),
    });
    let mut api = open(b"{}", Some(peer)).unwrap();
    let d = &mut *api;
    call(
        d,
        "provider.open",
        object!({"source":"usbip","audio":"application","profile":"DualSense"}),
    );
    assert!(d.call("pcm.open", br#"{"pad":2}"#).is_err());
    let connected = object!({"GamepadConnected":{"pad":2, "family":"Xbox", "capabilities":GamepadCapabilities{pcm_haptics:true,gyroscope:true,..Default::default()}}});
    let pending = call(d, "provider.apply", connected.clone());
    assert_eq!(pending["decision"]["disposition"]["Changed"], "Degrade");
    let device = attached.lock().unwrap()[0].clone();
    assert_eq!(device["vendor"], 0x054c);
    assert_eq!(device["interfaces"].as_array().unwrap().len(), 1);
    let transfer =
        object!({"bus_id":device["bus_id"],"transfer":{"endpoint":1,"input":true,"length":64}});
    assert_eq!(call(d, "provider.transfer", transfer.clone())["actual"], 64);
    assert_eq!(
        call(d, "provider.apply", connected.clone())["decision"]["disposition"],
        "Fulfilled"
    );
    let first = call(d, "pcm.open", object!({"pad":2}));
    assert!(d.call("pcm.open", br#"{"pad":2}"#).is_err());
    let mut body = format!("{}\n", first["bus_id"].as_str().unwrap()).into_bytes();
    body.extend([1, 2, 3, 4, 5, 6, 7, 8].repeat(240));
    assert!(d.call("pcm.write", &body[..body.len() - 1]).is_err());
    d.call("pcm.write", &body).unwrap();
    let feedback = get(d, "provider.feedback");
    assert_eq!(feedback["result"][0]["pad"], 2);
    assert_eq!(
        feedback["result"][0]["effect"]["HapticsPcm"],
        object!([5, 6, 7, 8].repeat(240))
    );
    assert_eq!(feedback["result"][1]["effect"]["MotionRate"]["hz"], 100);
    assert_eq!(get(d, "provider.feedback")["result"], object!([]));
    call(
        d,
        "provider.apply",
        object!({"GamepadState":{"pad":2,"active_mask":0,"buttons":0,"left_trigger":0,"right_trigger":0,"left_x":0,"left_y":0,"right_x":0,"right_y":0}}),
    );
    assert!(
        d.call("provider.transfer", &json(&transfer).unwrap())
            .is_err()
    );
    assert!(d.call("pcm.write", &body).is_err());
    call(d, "provider.apply", connected);
    let second = call(d, "pcm.open", object!({"pad":2,"usb":true}));
    assert_ne!(second["bus_id"], first["bus_id"]);
    assert!(d.call("pcm.write", &body).is_err());
    let read = call(
        d,
        "pcm.transfer",
        object!({"bus_id":second["bus_id"],"transfer":{"endpoint":0,"input":true,"length":18,"setup":[128,6,0,1,0,0,18,0]}}),
    );
    assert_eq!(read["actual"], 18);
    call(d, "pcm.close", second["bus_id"].clone());
    d.call("provider.close", &[]).unwrap();
    d.call("provider.close", &[]).unwrap();
    assert_eq!(attached.lock().unwrap().len(), 2);
    assert_eq!(closed.lock().unwrap().len(), 2);
}

#[test]
fn receiver_failure_survives_dropped_diagnostic_and_cleanup_runs_once() {
    let finished = Arc::new(AtomicBool::new(false));
    let stopped = finished.clone();
    let closed = Arc::new(Mutex::new(0));
    let count = closed.clone();
    let peer = Peer::new(move |method, data| match method {
        "devices.authorize" => authorize(data),
        "devices.attach" => json(true),
        "devices.finished" => json(stopped.load(Ordering::SeqCst)),
        "devices.close" => {
            *count.lock().unwrap() += 1;
            Err(Error::failed("receiver gone"))
        }
        _ => Err(Error::failed("diagnostic unavailable")),
    });
    let mut api = open(b"{}", Some(peer)).unwrap();
    let d = &mut *api;
    call(
        d,
        "provider.open",
        object!({"source":"usbip","audio":"composite"}),
    );
    call(d, "provider.apply", object!({"GamepadArrival":{"pad":0}}));
    finished.store(true, Ordering::SeqCst);
    let failed = get(d, "provider.feedback");
    assert_eq!(failed["decision"]["disposition"]["Changed"], "Degrade");
    assert!(
        failed["decision"]["explanation"]["reason"]
            .as_str()
            .unwrap()
            .contains("receiver")
    );
    assert_eq!(failed["result"][0]["effect"]["Rumble"]["high"], 0);
    assert_eq!(*closed.lock().unwrap(), 1);
    finished.store(false, Ordering::SeqCst);
    call(d, "provider.apply", object!({"GamepadArrival":{"pad":1}}));
    assert!(d.call("provider.close", &[]).is_err());
    drop(api);
    assert_eq!(*closed.lock().unwrap(), 2);
}

#[test]
fn desktop_callback_contract_checks_outcome_before_forwarding() {
    let current = Arc::new(Mutex::new(Scenario::Fulfilled));
    let diagnosed = Arc::new(AtomicBool::new(false));
    let scenario = current.clone();
    let seen = diagnosed.clone();
    let peer = Peer::new(move |method, data| match method {
        "devices.authorize" => authorize(data),
        "devices.diagnostic" => {
            let record: Value = parse(data)?;
            if record["warning"] == "Plugin operation outcome violated its contract" {
                assert_eq!(record["operation"], "devices.desktop.feedback");
                seen.store(true, Ordering::SeqCst);
            }
            Err(Error::failed("diagnostic dropped"))
        }
        "devices.desktop.cleanup" => Ok(vec![]),
        "devices.desktop.feedback" => {
            use Scenario::*;
            let scenario = *scenario.lock().unwrap();
            let changed = |action| {
                Decision::with_explanation(
                    Warning::new(
                        "Receiver busy",
                        "The receiver is busy",
                        "One operation could not complete",
                    )
                    .for_operation("devices.desktop.feedback", action)
                    .with_audit_id(27),
                )
            };
            let decision = match scenario {
                ExplainedFallback => object!(changed(FailureAction::UseFallback)),
                Failed => object!(changed(FailureAction::FailOperation)),
                Unanswered => object!({}),
                UnexplainedFallback => object!({"disposition":{"Changed":"UseFallback"}}),
                _ => object!(Decision::fulfilled()),
            };
            let result = match scenario {
                Idle => object!([]),
                Failed => Value::Null,
                _ => object!([{"pad":0,"effect":{"Lightbar":[1,2,3]}}]),
            };
            json(
                object!({"decision":decision,"result":result,"ok":!matches!(scenario,Failed|ContradictoryDisposition)}),
            )
        }
        _ => Err(Error::unsupported()),
    });
    let mut api = open(b"{}", Some(peer)).unwrap();
    call(
        &mut *api,
        "provider.open",
        object!({"source":"usbip","desktop_callback":true}),
    );
    contract::verify(|scenario| {
        *current.lock().unwrap() = scenario;
        let response = get(&mut *api, "provider.feedback");
        let effect = if response["ok"] == false {
            if scenario == Scenario::Failed {
                assert_eq!(response["decision"]["explanation"]["audit_id"], 27);
                assert!(response["result"].is_null());
            }
            Effect::Failed
        } else if response["decision"]["disposition"]["Changed"] == "UseFallback" {
            assert_eq!(response["decision"]["explanation"]["audit_id"], 27);
            Effect::Fallback
        } else if response["result"] == object!([]) {
            Effect::Idle
        } else {
            Effect::Delivered
        };
        (effect, diagnosed.swap(false, Ordering::SeqCst))
    });
}

#[test]
fn two_sessions_isolate_input_and_rumble_even_for_the_same_slot() {
    let buses = Arc::new(Mutex::new(Vec::<Value>::new()));
    let registered = buses.clone();
    let peer = Peer::new(move |method, data| match method {
        "devices.authorize" => authorize(data),
        "devices.attach" => {
            registered
                .lock()
                .unwrap()
                .push(parse::<Value>(data)?["bus_id"].clone());
            json(true)
        }
        "devices.close" => Ok(vec![]),
        "devices.finished" => json(false),
        _ => Err(Error::unsupported()),
    });
    let mut a = open(b"{}", Some(peer.clone())).unwrap();
    let mut b = open(b"{}", Some(peer)).unwrap();
    for api in [&mut *a, &mut *b] {
        call(api, "provider.open", object!({"source":"usbip"}));
        call(api, "provider.apply", object!({"GamepadArrival":{"pad":0}}));
    }
    let buses = buses.lock().unwrap().clone();
    assert_ne!(buses[0], buses[1]);
    let read =
        |bus: &Value| object!({"bus_id":bus,"transfer":{"endpoint":1,"input":true,"length":64}});
    call(
        &mut *a,
        "provider.apply",
        object!({"GamepadButton":{"pad":0,"usage":1,"pressed":true}}),
    );
    assert!(
        b.call("provider.transfer", &json(read(&buses[0])).unwrap())
            .is_err()
    );
    assert_eq!(
        call(&mut *a, "provider.transfer", read(&buses[0]))["data"][8],
        0x28
    );
    assert_eq!(
        call(&mut *b, "provider.transfer", read(&buses[1]))["data"][8],
        8
    );
    let mut data = vec![0; 48];
    data[..5].copy_from_slice(&[2, 1, 0, 1, 2]);
    call(
        &mut *b,
        "provider.transfer",
        object!({"bus_id":buses[1],"transfer":{"endpoint":2,"input":false,"length":48,"data":data}}),
    );
    assert_eq!(get(&mut *a, "provider.feedback")["result"], object!([]));
    drop(a);
    assert_eq!(
        get(&mut *b, "provider.feedback")["result"][0]["effect"]["Rumble"]["low"],
        514
    );
}

#[test]
fn desktop_apply_returns_decision_and_discarded_text_stays_out_of_diagnostics() {
    let peer = Peer::new(|method, data| match method {
        "devices.authorize" => authorize(data),
        "devices.desktop.apply" if data == br#"{"Text":"test word"}"# => {
            Err(Error::failed("test word"))
        }
        "devices.desktop.apply" => {
            json(object!({"ok":true,"result":null,"decision":Decision::fulfilled()}))
        }
        "devices.desktop.cleanup" => Ok(vec![]),
        "devices.diagnostic" => {
            assert!(!std::str::from_utf8(data).unwrap().contains("test word"));
            Ok(vec![])
        }
        _ => Err(Error::unsupported()),
    });
    let mut api = open(b"{}", Some(peer)).unwrap();
    call(
        &mut *api,
        "provider.open",
        object!({"source":"usbip","desktop_callback":true}),
    );
    let failed = call(&mut *api, "provider.apply", object!({"Text":"test word"}));
    assert_eq!(failed["ok"], false);
    assert!(!failed.to_string().contains("test word"));
    let recovered = call(
        &mut *api,
        "provider.apply",
        object!({"Key":{"usage":4,"pressed":false}}),
    );
    assert_eq!(recovered["decision"]["disposition"], "Fulfilled");
    assert_eq!(recovered["ok"], true);
}

#[cfg(target_os = "macos")]
#[test]
fn macusbip_can_delegate_desktop_input_without_a_quartz_member() {
    let count = Arc::new(Mutex::new(0));
    let cleanups = count.clone();
    let peer = Peer::new(move |method, data| match method {
        "devices.authorize" => {
            let request: Value = parse(data)?;
            let route = match request["operation"].as_str() {
                Some("provider.open") => &request["request"],
                Some("provider.apply" | "provider.feedback") => &request["target"],
                _ => panic!("unexpected request {request}"),
            };
            assert_eq!(route["source"], "macusbip_callback");
            assert!(route.get("member").is_none());
            assert_eq!(route["xbox_route"], "GameController");
            authorize(data)
        }
        "devices.desktop.apply" => {
            assert_eq!(
                parse::<Value>(data)?,
                object!({"PointerMove":{"dx":3,"dy":7}})
            );
            json(object!({"ok":true,"decision":Decision::fulfilled()}))
        }
        "devices.desktop.feedback" => {
            assert!(data.is_empty());
            json(object!({"ok":true,"result":[],"decision":Decision::fulfilled()}))
        }
        "devices.desktop.cleanup" => {
            *cleanups.lock().unwrap() += 1;
            Ok(vec![])
        }
        _ => Err(Error::unsupported()),
    });
    let mut api = open(b"{}", Some(peer)).unwrap();
    let d = &mut *api;
    // A callback route can never ask for ownership of the native seat.
    assert!(
        d.call(
            "provider.open",
            br#"{"source":"macusbip_callback","member":"seat"}"#
        )
        .is_err()
    );
    call(
        d,
        "provider.open",
        object!({"source":"macusbip_callback","xbox_route":"GameController"}),
    );
    let reply = call(
        d,
        "provider.apply",
        object!({"PointerMove":{"dx":3,"dy":7}}),
    );
    assert_eq!(reply["ok"], true);
    assert_eq!(get(d, "provider.feedback")["result"], object!([]));
    assert!(
        d.call("provider.position", br#"{"display_id":1,"x":0,"y":0}"#)
            .is_err()
    );
    d.call("provider.close", &[]).unwrap();
    drop(api);
    assert_eq!(*count.lock().unwrap(), 1);
}
