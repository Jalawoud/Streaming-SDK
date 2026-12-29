//! Private media transforms and host-provided, metadata-only planning.
use super::{Endpoint, Result, call, json, parse, peer, read, write};
use std::sync::{Arc, Mutex};
use streaming_host_sdk::{
    interfaces::worker::Router,
    participation::Region,
    session::{processing as plans, worker},
};

pub(super) fn media() -> Result<()> {
    let stream = read();
    let log = Arc::new(Mutex::new(Vec::new()));
    let history = log.clone();
    let mut endpoint = Endpoint::open_with(
        "session",
        br#"{"observe":["opus","raw","video"],
             "pipeline":{"encoder":true,"audio":true,"monitor":["opus","raw","video"]}}"#,
        move |name, payload| {
            let mut seen = history.lock().unwrap();
            if name == "session.monitor" {
                let frame = parse(payload);
                let media = &frame["media"];
                let kind = media["kind"].as_str().unwrap();
                assert_eq!(frame["stream"]["session_id"], 41);
                assert_eq!(media["sequence"], 2);
                if kind == "raw" {
                    assert_eq!(media["planes"][0]["size"], 4);
                    assert_eq!(media["storage"], "cpu");
                } else {
                    assert_eq!(media["size"], 3);
                }
                seen.push(kind.to_owned());
                return Ok(vec![]);
            }
            seen.push(name.to_owned());
            Ok(match name {
                "session.opus/3/124" => {
                    assert_eq!(payload, [248, 255, 254]);
                    vec![]
                }
                "session.video/3/124/1/0" => {
                    assert_eq!(payload, [0, 0, 1, 101]);
                    vec![]
                }
                "session.raw/3/124/1/1/1/4/4" => {
                    assert_eq!(payload, [0, 128, 0, 255]);
                    vec![]
                }
                "session.audio/2" => {
                    assert_eq!(payload, [248, 255, 254]);
                    vec![248, 0, 254]
                }
                "session.encoder.input" => {
                    assert!(payload.ends_with(&[1, 2, 3, 4]));
                    let mut edited = payload.to_vec();
                    *edited.last_mut().unwrap() = 7;
                    edited
                }
                "session.encoder.submit" => {
                    assert!(payload.ends_with(&[1, 2, 3, 7]));
                    let mut packet = br#"{"Output":{"sequence":2,"timestamp_ns":123,"keyframe":true,"after_reference_invalidation":false,"pyrowave":null}}"#.to_vec();
                    packet.extend_from_slice(&[b'\n', 1, 101, 128]);
                    packet
                }
                "session.encoder.output" => {
                    assert!(payload.ends_with(&[1, 101, 128]));
                    let mut edited = payload.to_vec();
                    *edited.last_mut().unwrap() = 129;
                    edited
                }
                _ => peer(name, payload)?,
            })
        },
    )?;
    let mut audio = 2u64.to_le_bytes().to_vec();
    audio.extend_from_slice(&[248, 255, 254]);
    let mut video = br#"{"Cpu":{"width":1,"height":1,"format":"Rgba8","sequence":2,"timestamp_ns":123,"color":null,"planes":[{"offset":0,"stride":4}]}}"#.to_vec();
    video.extend_from_slice(&[b'\n', 1, 2, 3, 4]);
    assert!(endpoint.call("stream.audio", &audio).is_err());
    call(&mut endpoint, "prepare", stream.clone())?;
    assert!(endpoint.call("video/3/124/2/0", &[1]).is_err());
    assert!(endpoint.call("raw/3/124/1/1/1/4/4", &[0]).is_err());
    for (method, payload) in [
        ("opus/3/124", &[248, 255, 254][..]),
        ("video/3/124/1/0", &[0, 0, 1, 101][..]),
        ("raw/3/124/1/1/1/4/4", &[0, 128, 0, 255][..]),
    ] {
        assert!(endpoint.call(method, payload)?.is_empty());
    }
    let output = endpoint.call("stream.audio", &audio)?;
    let unit = endpoint.call("stream.encoder", &video)?;
    let n = unit.iter().position(|c| *c == b'\n').unwrap();
    assert_eq!(parse(&unit[..n])["Output"]["sequence"], 2);
    call(
        &mut endpoint,
        "event",
        json!({"stream":stream, "phase":"ended"}),
    )?;
    assert!(endpoint.call("stream.audio", &audio).is_err());
    assert!(endpoint.call("stream.encoder", &video).is_err());
    endpoint.close()?;
    write(json!({"order": *log.lock().unwrap(), "audio":output, "encoded":unit[n+1..]}));
    Ok(())
}

// The plan is conditional on two matching approved notices. No image,
// compressed bytes, resource identifier or cross-process pointer is needed.
pub(super) fn metadata() -> Result<()> {
    const ID: &str = "example.processing";
    let observations = Mutex::new((None, None));
    let mut router = Router::new(ID, 1, 0);
    worker::add_capture_observer(
        &mut router,
        plans::CAPTURE_OBSERVE.method(ID, 1, 0, "capture"),
        |event, _, decision| {
            let plans::CaptureStatus::Frame {
                sequence,
                timestamp_ns,
                width,
                height,
            } = event.status
            else {
                panic!("expected a captured frame")
            };
            assert_eq!((width, height), (event.stream.width, event.stream.height));
            assert_eq!(event.attempt, 8);
            observations.lock().unwrap().0 = Some((
                event.stream.session_id,
                event.stream.generation,
                sequence,
                timestamp_ns,
            ));
            Ok(decision.fulfill(()))
        },
    )
    .unwrap();
    worker::add_encoder_observer(
        &mut router,
        plans::ENCODER_OBSERVE.method(ID, 1, 0, "encoded"),
        |event, _, decision| {
            assert_eq!((event.unit.keyframe, event.unit.bytes), (true, 241));
            observations.lock().unwrap().1 = Some((
                event.stream.session_id,
                event.stream.generation,
                event.unit.sequence,
                event.unit.timestamp_ns,
            ));
            Ok(decision.fulfill(()))
        },
    )
    .unwrap();
    worker::add_plan(
        &mut router,
        plans::ENCODER_PLAN.method(ID, 1, 0, "plan"),
        |stream, _, decision| {
            let seen = observations.lock().unwrap();
            let complete = seen.0.is_some_and(|(session, generation, _, _)| {
                session == stream.session_id && generation == stream.generation
            }) && seen.0 == seen.1;
            let plan = plans::EncoderPlan {
                region: Some(Region {
                    x: 4,
                    y: 8,
                    width: 32,
                    height: 16,
                    qp_delta: -3,
                }),
                ..Default::default()
            };
            Ok(decision.fulfill((complete && plan.matches(stream)).then_some(plan)))
        },
    )
    .unwrap();
    router.publish().unwrap();
    Ok(())
}
