use super::*;
use host::outcome::contract::{self, Effect, Scenario};
use serde_json::Value;
use std::sync::{Arc, Mutex};
fn call(e: &mut dyn Endpoint, method: &str, input: Value) -> Value {
    parse(&e.call(method, &json(input).unwrap()).unwrap()).unwrap()
}

#[test]
fn stage_checks_and_retires_failed_handlers() {
    let response = Arc::new(Mutex::new(Vec::new()));
    let peer = response.clone();
    let mut e = open(
        b"{}",
        Some(Peer::new(move |m, _| match m {
            "extensions.process/gain" => Ok(peer.lock().unwrap().clone()),
            "extensions.open/gain" | "extensions.close/gain" => Ok(vec![]),
            _ => Err(Error::unsupported()),
        })),
    )
    .unwrap();
    let e = &mut *e;
    let snapshot = call(e, "stage.register", object!({"id":"gain","title":"Gain"}));
    assert_eq!(call(e, "stage.open", Value::Null)["active"], object!([]));
    call(
        e,
        "stage.save",
        object!({"id":"gain","revision":snapshot["revision"],"values":{"enabled":true}}),
    );
    assert_eq!(e.call("stage.process", b"old").unwrap(), b"old");
    contract::verify(|scenario| {
        assert_eq!(call(e, "stage.open", Value::Null)["active"][0][0], "gain");
        use Scenario::*;
        let success = object!({"disposition":"Fulfilled"});
        let change = |action: &str| object!({"disposition":{"Changed":action},"explanation":{"warning":"Issue","operation":"stage.process","action":action,"reason":"Failure","outcome":"Using alternative","audit_id":8}});
        let (ok, d) = match scenario {
            Fulfilled | Idle | Recovery => (true, success),
            Failed => (false, change("FailOperation")),
            ExplainedFallback => (true, change("UseFallback")),
            Unanswered => (true, object!({})),
            UnexplainedFallback => (true, object!({"disposition":{"Changed":"UseFallback"}})),
            ContradictoryDisposition => (false, success),
        };
        let mut reply = json(
            object!({"decision":d,"result":if ok{object!({"Ok":null})}else{object!({"Err":null})}}),
        )
        .unwrap();
        reply.push(b'\n');
        if scenario != Idle {
            reply.extend([0, 255, 1])
        }
        *response.lock().unwrap() = reply;
        let result = e.call("stage.process", b"original");
        let status = call(e, "stage.status", Value::Null);
        let last = &status["last"];
        let effect = match result {
            Ok(data) if data.is_empty() => Effect::Idle,
            Ok(data) => {
                assert_eq!(data, [0, 255, 1]);
                if last["decision"]["explanation"]["audit_id"] == 8 {
                    Effect::Fallback
                } else {
                    Effect::Delivered
                }
            }
            Err(_) => {
                assert_eq!(status["active"], object!([]));
                assert_eq!(e.call("stage.process", b"next").unwrap(), b"next");
                Effect::Failed
            }
        };
        (effect, last["violation"].is_string())
    });
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn planning_and_generation_notifications_use_real_watch() {
    let peer = Peer::new(|m, b| {
        let value = match m {
            "extensions.prepare/one" => object!({"prefer_encoder":"test/cpu","rumble_percent":200}),
            "extensions.prepare/two" => object!({"prefer_encoder":"other","rumble_percent":0}),
            "extensions.event/one" | "extensions.event/two" => Value::Null,
            "extensions.input/x" => {
                assert_eq!(parse::<Value>(b)?["Key"]["usage"], 5);
                return json(object!({"Key":{"usage":6,"pressed":true}}));
            }
            "extensions.feedback/x" => return Ok(b.to_vec()),
            _ => return Err(Error::unsupported()),
        };
        json(object!({"result":{"Ok":value},"decision":Decision::fulfilled()}))
    });
    let mut endpoint = open(
        br#"{"listeners":["one","two"],"monitor":true,"input_hooks":["x"]}"#,
        Some(peer),
    )
    .unwrap();
    let e = &mut *endpoint;
    let begin = |generation: u64| object!({"stream":{"session_id":8,"generation":generation,"resuming":generation>1,"app_id":3,"width":1280,"height":720,"fps":60,"bitrate_bps":8000000,"codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":true,"audio_duration_ms":5,"controller":true,"haptics_pcm":false},"remaining_ms":1000});
    let plan = call(e, "begin", begin(1));
    assert_eq!(plan["prefer_encoder"], "test/cpu");
    assert_eq!(plan["plan"]["rumble_percent"], 0);
    call(e, "activate", Value::Null);
    call(e, "connected", Value::Null);
    call(
        e,
        "application",
        object!(["starting", "running", "running"]),
    );
    assert_eq!(call(e, "monitor", Value::Null)["application"], "running");
    assert_eq!(
        call(e, "input", object!({"Key":{"usage":5,"pressed":true}}))["Key"]["usage"],
        6
    );
    assert_eq!(
        call(
            e,
            "feedback",
            object!([{"pad":0,"effect":{"Rumble":{"low":100,"high":100}}}])
        )[0]["effect"]["Rumble"]["low"],
        0
    );
    call(e, "pause", Value::Null);
    assert_eq!(call(e, "monitor", Value::Null)["paused"]["generation"], 1);
    call(e, "begin", begin(2));
    call(e, "activate", Value::Null);
    call(e, "connected", Value::Null);
    let snapshot = call(e, "monitor", Value::Null);
    assert!(snapshot["paused"].is_null());
    assert_eq!(snapshot["active"]["stream"]["generation"], 2);
    call(e, "finish", Value::Null);
    assert!(call(e, "monitor", Value::Null)["active"].is_null());
}
#[cfg(target_os = "linux")]
#[test]
fn trusted_empty_observer_list() {
    let config = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(config.path(), br#"{"hooks":[]}"#).unwrap();
    let mut e = open(b"{}", None).unwrap();
    assert_eq!(call(&mut *e, "observers.load", object!(config.path())), 0);
    assert_eq!(
        call(
            &mut *e,
            "observers.observe",
            object!({"attempt":1,"source":{"connector":1},"event":{"stage":"before"}})
        ),
        0
    );
}

#[cfg(target_os = "linux")]
#[test]
fn graph_attachment_preserves_optional_routes_and_rejects_bad_config() {
    let graph = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(graph.path(), br#"{"providers":[]}"#).unwrap();
    let config = json(object!({"graph":graph.path(),"monitor":true})).unwrap();
    let mut e = open(&config, None).unwrap();
    assert_eq!(call(&mut *e, "monitor", Value::Null)["revision"], 0);
    std::fs::write(graph.path(),br#"{"providers":[],"hooks":[{"name":"session.prepare.v1","timeout_ms":30,"participants":[{"interface":"acme.session","major":1,"operation":"prepare"}]}]}"#).unwrap();
    let mut session = open(&config, None).unwrap();
    let stream = object!({"session_id":8,"generation":1,"resuming":false,"app_id":3,"width":1280,"height":720,"fps":60,"bitrate_bps":8000000,"codec":"H264","bit_depth":"Eight","chroma":"Yuv420","hdr_requested":false,"audio":true,"audio_duration_ms":5,"controller":true,"haptics_pcm":false});
    let result = call(
        &mut *session,
        "begin",
        object!({"stream":stream,"remaining_ms":1000}),
    );
    assert_eq!(result["plan"], object!(StreamPlan::default()));
    std::fs::write(graph.path(), br#"{"providers":[],"unexpected":true}"#).unwrap();
    assert!(open(&config, None).is_err());
}
