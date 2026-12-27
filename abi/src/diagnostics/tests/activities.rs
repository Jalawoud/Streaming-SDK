use super::*;

fn read(reader: &mut dyn Endpoint) -> Vec<Value> {
    let mut records = Vec::new();
    for _ in 0..4 {
        let batch = call(reader, "trace.read", Value::Null).unwrap();
        let events = batch["events"].as_array().unwrap();
        records.extend_from_slice(events);
        if events.len() < 256 {
            break;
        }
    }
    records
}

fn queued(events: &[Value], name: &str) -> Value {
    events
        .iter()
        .find(|e| e["kind"] == "queued" && e["operation"] == name)
        .unwrap()
        .clone()
}

fn terminal(events: &[Value], id: &Value) -> Value {
    let outcomes: Vec<_> = events
        .iter()
        .filter(|e| e["kind"] == "finished" && e["id"] == *id)
        .collect();
    assert_eq!(outcomes.len(), 1);
    outcomes[0]["outcome"].clone()
}

#[test]
fn transfer_preserves_owner_parent_flow_and_excludes_simultaneous_access() {
    let _guard = TRACE_READER.lock().unwrap();
    let mut reader = open(br#"{"recorder_capacity":1024}"#, None).unwrap();
    let mut producer = open(br#"{"owner":"trace-handoff","worker_logger":true}"#, None).unwrap();
    assert_eq!(
        producer.call("log.owner", b"").unwrap(),
        br#""trace-handoff""#
    );
    let pool = producer.share("activities").unwrap();
    with_shared(std::slice::from_ref(&pool), || {
        assert!(open(br#"{"owner":"someone-else"}"#, None).is_err());
        assert!(open(br#"{"recorder_capacity":1024}"#, None).is_err());
    });
    let frame = json!({"operation":"handoff.frame","track":"video","budget_ns":9000,"age_ns":500});
    let handle = call(&mut *producer, "trace.queue_at", frame).unwrap();
    assert_eq!(handle, 1);
    let mut stranger = open(br#"{"owner":"trace-handoff"}"#, None).unwrap();
    assert!(call(&mut *stranger, "activity.drop", handle.clone()).is_err());
    let (started, receiving) = mpsc::channel();
    let (resume, resume_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let resume_rx = Mutex::new(resume_rx);
        let peer = Peer::new(move |method, input| {
            assert_eq!(input, b"1");
            assert_eq!(service("trace.outcome", b"")?, br#""completed""#);
            match method {
                "diagnostics.enter" => {
                    service("trace.observe_outcome", br#""idle""#)?;
                    assert_eq!(service("trace.outcome", b"")?, br#""idle""#);
                    service("trace.mark", br#""first.stage""#)?;
                    service(
                        "trace.warning",
                        br#"{"level":"Warn","message":"Receiver delayed"}"#,
                    )?;
                    let child = service(
                        "trace.queue",
                        br#"{"operation":"handoff.child","track":"plugin","budget_ns":42}"#,
                    )?;
                    started.send(child).unwrap();
                    resume_rx
                        .lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(5))
                        .unwrap();
                }
                "diagnostics.context" => {
                    service("trace.mark", br#""second.stage""#)?;
                }
                _ => panic!("unexpected callback"),
            }
            Ok(vec![0, 255])
        });
        let mut endpoint = with_shared(&[pool], || open(b"{}", Some(peer))).unwrap();
        assert_eq!(
            endpoint.call("log.owner", b"").unwrap(),
            br#""trace-handoff""#
        );
        for method in ["activity.enter", "activity.context"] {
            assert_eq!(endpoint.call(method, b"1").unwrap(), [0, 255]);
            assert!(service("trace.outcome", b"").is_err());
            assert!(
                endpoint
                    .call("trace.observe_outcome", br#""failed""#)
                    .is_err()
            );
        }
        call(&mut *endpoint, "activity.finish", json!([1, "busy"])).unwrap();
        // A later top-level plugin call must have neither parent nor flow.
        call(
            &mut *endpoint,
            "trace.queue",
            json!({"operation":"handoff.abandoned","track":"plugin","budget_ns":4}),
        )
        .unwrap();
    });
    let child: u64 = parse(&receiving.recv_timeout(Duration::from_secs(5)).unwrap()).unwrap();
    assert_eq!(
        call(&mut *producer, "activity.finish", json!([1, "failed"]))
            .unwrap_err()
            .code,
        4
    );
    assert_eq!(producer.call("activity.drop", b"1").unwrap_err().code, 4);
    call(&mut *producer, "activity.result", json!([child, true])).unwrap();
    drop(producer);
    resume.send(()).unwrap();
    worker.join().unwrap();

    let events = read(&mut *reader);
    let frame = queued(&events, "handoff.frame");
    let child = queued(&events, "handoff.child");
    let abandoned = queued(&events, "handoff.abandoned");
    assert_eq!(frame["plugin"], "trace-handoff");
    assert_eq!(frame["instance"], child["instance"]);
    assert_eq!(child["parent"], frame["id"]);
    assert_eq!(child["flow"], frame["id"]);
    assert!(abandoned["parent"].is_null() && abandoned["flow"].is_null());
    let parts: Vec<_> = events.iter().filter(|e| e["id"] == frame["id"]).collect();
    assert_eq!(parts.iter().filter(|e| e["kind"] == "started").count(), 1);
    assert_eq!(parts[2]["name"], "first.stage");
    assert_eq!(parts[3]["name"], "second.stage");
    assert!(events.iter().any(|e| e["plugin"] == "trace-handoff"
        && e["action"] == frame["id"]
        && e["message"] == "Receiver delayed"));
    assert_eq!(terminal(&events, &frame["id"]), "busy");
    assert_eq!(terminal(&events, &child["id"]), "completed");
    assert_eq!(terminal(&events, &abandoned["id"]), "interrupted");
}

#[test]
fn failed_or_unwinding_callbacks_release_once_and_restore_the_outer_context() {
    let _guard = TRACE_READER.lock().unwrap();
    let mut reader = open(br#"{"recorder_capacity":1024}"#, None).unwrap();
    let outer = Trace::bind("outer").action("escaping.outer", Duration::ZERO);
    let entered = outer.enter();
    host::trace::observe_outcome(host::trace::Outcome::Replaced);
    let peer = Peer::new(|method, _| {
        service("trace.observe_outcome", br#""busy""#)?;
        if method == "diagnostics.context" {
            panic!("test callback unwound")
        }
        Err(Error::failed("callback stopped"))
    });
    let mut endpoint = open(br#"{"owner":"escaping"}"#, Some(peer)).unwrap();
    let e = &mut *endpoint;
    for op in ["escaping.error", "escaping.panic"] {
        call(
            e,
            "trace.queue",
            json!({"operation":op,"track":"input","budget_ns":50}),
        )
        .unwrap();
    }
    let error = e.call("activity.enter", b"1").unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        (2, "callback stopped")
    );
    assert_eq!(recorder::outcome_name(entered.outcome()), "replaced");
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(
            || e.call("activity.context", b"2")
        ))
        .is_err()
    );
    assert_eq!(recorder::outcome_name(entered.outcome()), "replaced");
    assert!(service("trace.mark", br#""late""#).is_err());
    assert!(e.call("activity.drop", b"1").is_err());
    assert!(e.call("activity.drop", b"2").is_err());
    drop(entered);
    drop(outer);
    let events = read(&mut *reader);
    for (op, expected) in [
        ("escaping.error", "failed"),
        ("escaping.panic", "interrupted"),
    ] {
        let q = queued(&events, op);
        assert_eq!(q["flow"], q["id"]);
        assert_eq!(q["parent"], queued(&events, "escaping.outer")["id"]);
        assert_eq!(terminal(&events, &q["id"]), expected);
    }
}

#[test]
fn bounded_pool_does_not_recycle_or_consume_invalid_handles() {
    let _guard = TRACE_READER.lock().unwrap();
    let mut reader = open(br#"{"recorder_capacity":1024}"#, None).unwrap();
    let mut endpoint = open(b"{}", None).unwrap();
    let e = &mut *endpoint;
    let request = br#"{"operation":"bounded.queue","track":"input","budget_ns":0}"#;
    assert!(e.call("trace.queue", &[b' '; 8193]).is_err());
    assert!(e.call("trace.queue_at", request).is_err());
    for id in 1..=256 {
        assert_eq!(
            e.call("trace.queue", request).unwrap(),
            id.to_string().as_bytes()
        );
    }
    assert!(e.call("activity.enter", b"1").is_err());
    assert!(e.call("activity.finish", br#"[1,"unknown"]"#).is_err());
    assert_eq!(e.call("trace.queue", request).unwrap_err().code, 2);
    e.call("activity.drop", b"1").unwrap();
    assert_eq!(e.call("trace.queue", request).unwrap(), b"257");
    assert!(e.call("activity.drop", b"1").is_err());
    drop(endpoint);
    read(&mut *reader);
}
