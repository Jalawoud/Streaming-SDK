use super::*;
use host::{
    logging::Warning,
    outcome::contract::{self, Effect, Scenario},
};
use serde_json::{Value, json};
use std::{
    io,
    sync::{Arc, Mutex},
};

pub(super) const INFO:&[u8]=br#"{"session_id":1,"generation":4,"resuming":false,"app_id":3,"width":640,"height":480,"fps":60,"bitrate_bps":1000000,"codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":true,"audio_duration_ms":5,"controller":true,"haptics_pcm":false}"#;
fn fulfilled(value: Value) -> Result<Vec<u8>> {
    json(json!({"result":{"Ok":value},"decision":{"disposition":"Fulfilled"}}))
}
fn call(endpoint: &mut dyn Endpoint, method: &str, bytes: &[u8]) -> Value {
    parse(&endpoint.call(method, bytes).unwrap()).unwrap()
}
#[test]
fn operation_contract_survives_dropped_diagnostic() {
    use Scenario::*;
    contract::verify(|scenario| {
        let change = |action| {
            Decision::explained(
                &Logger::new(|_| Err(io::ErrorKind::BrokenPipe.into())),
                Warning::new(
                    "Encoder request",
                    "Device busy",
                    "Use the alternate provider",
                )
                .for_operation("session.prepare", action)
                .with_audit_id(42),
            )
        };
        let decision = match scenario {
            Fulfilled | Idle | Recovery => Decision::fulfilled(),
            Failed | ContradictoryDisposition => change(FailureAction::FailOperation),
            ExplainedFallback => change(FailureAction::UseFallback),
            Unanswered => Decision::default(),
            UnexplainedFallback => parse(br#"{"disposition":{"Changed":"UseFallback"}}"#).unwrap(),
        };
        let result = match scenario {
            Failed => Err(()),
            Idle => Ok(StreamPlan::default()),
            _ => Ok(StreamPlan {
                rumble_percent: Some(0),
                ..Default::default()
            }),
        };
        let response = json(Completion { result, decision }).unwrap();
        let mut session = open(b"{}", Some(Peer::new(move |_, _| Ok(response.clone())))).unwrap();
        let reply = call(&mut *session, "prepare", INFO);
        let diagnostic = &reply["decision"]["explanation"];
        let violation = diagnostic["warning"] == "Portable plugin outcome violated its contract";
        let effect = if reply["result"].get("Err").is_some() {
            if !violation {
                assert_eq!(diagnostic["audit_id"], 42);
            }
            Effect::Failed
        } else if diagnostic["action"] == "UseFallback" {
            assert_eq!(diagnostic["audit_id"], 42);
            Effect::Fallback
        } else if reply["result"]["Ok"]["rumble_percent"] == 0 {
            Effect::Delivered
        } else {
            Effect::Idle
        };
        (effect, violation)
    });
}
#[test]
fn gated_transforms_media_and_cleanup() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let captures = log.clone();
    let peer = Peer::new(move |m, b| {
        captures.lock().unwrap().push(m.to_owned());
        match m {
            "session.prepare" => fulfilled(json!({"invert_left_y":false})),
            "session.event" => fulfilled(Value::Null),
            "session.input" => Ok(br#"{"PointerMove":{"dx":5,"dy":2}}"#.to_vec()),
            "session.feedback" => {
                Ok(br#"[{"pad":1,"effect":{"Rumble":{"low":3,"high":4}}}]"#.to_vec())
            }
            "session.invoke/player.control/2/get" => Ok(b.to_vec()),
            "session.opus/3/4" | "session.raw/1/2/1/1/1/4/4" | "session.video/2/3/1/0" => {
                assert_eq!(b, [0, 2, 3, 255]);
                Ok(vec![])
            }
            "session.cleanup" => Ok(vec![]),
            _ => panic!("unexpected callback"),
        }
    });
    let config=br#"{"cleanup":true,"input":true,"feedback":true,"observe":["opus","video","raw"],"invoke":[{"interface":"player.control","major":2,"operation":"get"}]}"#;
    let mut e = open(config, Some(peer)).unwrap();
    let packet = [0, 2, 3, 255];
    assert!(e.call("opus/3/4", &packet).is_err());
    assert!(e.call("invoke/player.control/1/get", &packet).is_err());
    assert_eq!(
        e.call("invoke/player.control/2/get", &packet).unwrap(),
        packet
    );
    assert_eq!(
        call(&mut *e, "prepare", INFO)["result"]["Ok"]["invert_left_y"],
        false
    );
    for op in ["opus/3/4", "raw/1/2/1/1/1/4/4", "video/2/3/1/0"] {
        assert_eq!(e.call(op, &packet).unwrap(), Vec::<u8>::new())
    }
    assert!(e.call("raw/1/2/1/1/1/4/3", &packet[..3]).is_err());
    assert!(e.call("input", br#"{"GamepadArrival":{"pad":1}}"#).is_err());
    assert_eq!(
        call(&mut *e, "input", br#"{"PointerMove":{"dx":1,"dy":2}}"#)["PointerMove"]["dx"],
        5
    );
    assert_eq!(
        call(
            &mut *e,
            "feedback",
            br#"[{"pad":1,"effect":{"Rumble":{"low":10,"high":12}}}]"#
        )[0]["effect"]["Rumble"]["low"],
        3
    );
    let event = json(json!({"stream":parse::<Value>(INFO).unwrap(),"phase":"paused"})).unwrap();
    assert_eq!(
        call(&mut *e, "event", &event)["decision"]["disposition"],
        "Fulfilled"
    );
    assert!(e.call("opus/3/4", &packet).is_err());
    e.call("cleanup", &[]).unwrap();
    assert!(e.call("cleanup", &[]).is_err());
    drop(e);
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|v| v.as_str() == "session.cleanup")
            .count(),
        1
    );
}
#[test]
fn plan_validation_and_screen_ownership() {
    let mut e = open(b"{}", None).unwrap();
    let merged = call(
        &mut *e,
        "merge",
        br#"[{"rumble_percent":101},{"rumble_percent":0},{"rumble_percent":12}]"#,
    );
    assert_eq!(merged["plan"]["rumble_percent"], 0);
    assert_eq!(merged["rejected"][0][0], 0);
    let screens = call(
        &mut *e,
        "screens",
        br#"[false,[["streaming","retained"],["retained"]]]"#,
    );
    assert_eq!(screens["selected"], 1);
    assert_eq!(screens["streaming"], 1);
    assert!(
        e.call("audio_plan", br#"{"left_percent":0,"right_percent":200}"#)
            .is_err()
    );
    assert_eq!(
        call(
            &mut *e,
            "rgb",
            b"[[[0,1000,0,0],[1000,0,0,0],[0,0,1000,0]],[7,15,1],255]"
        ),
        json!([15, 7, 1])
    );
}

#[test]
fn application_cleanup_runs_once_even_after_failed_attach() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let captures = log.clone();
    let peer = Peer::new(move |m, _| {
        captures.lock().unwrap().push(m.to_owned());
        if m == "session.application" {
            Err(Error::failed("start failure"))
        } else {
            Ok(vec![])
        }
    });
    let mut endpoint = open(br#"{"application":true}"#, Some(peer)).unwrap();
    assert!(endpoint.call("application", INFO).is_err());
    assert!(endpoint.call("application", INFO).is_err());
    endpoint.call("cleanup", &[]).unwrap();
    drop(endpoint);
    assert_eq!(
        *log.lock().unwrap(),
        ["session.application", "session.application.cleanup"]
    );
}
