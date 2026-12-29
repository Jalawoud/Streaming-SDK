//! Real v4 worker regression. On Linux this requires Bubblewrap and user
//! namespaces. A failed isolated launch is a test failure, never a skip.
#[cfg(any(target_os = "linux", windows))]
fn main() -> Result<(), streaming_plugin_groups::Error> {
    if let Some(grants) = streaming_security::EffectiveGrants::from_env()? {
        return suite::worker(grants);
    }
    suite::verify()
}

#[cfg(not(any(target_os = "linux", windows)))]
fn main() {}

#[cfg(any(target_os = "linux", windows))]
mod suite {
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
        thread,
        time::{Duration, Instant},
    };
    use streaming_plugin_groups::{
        Descriptor, Error, Group, InterfaceError, MessageIdentity, Method, Requirement, inspect,
    };
    use streaming_sandbox::protocol::{
        interfaces::{
            Services,
            extensions::{Cursor, Topic},
            worker,
        },
        state::{StateStore, worker::private},
    };
    use streaming_security::EffectiveGrants;

    const WAIT: Duration = Duration::from_secs(3);
    const A: &str = "test.reader";
    const B: &str = "test.panel";
    const STATUS: Topic<u64> = Topic::new("test.status");
    const RESPONSE: Topic<bool> = Topic::new("test.return");
    const TRUSTED: Topic<bool> = Topic::new("test.active");
    const READ: Method<(), Option<String>> = Method::new(A, 1, 1, "read");
    const PUBLISH: Method<u64, bool> = Method::new(A, 1, 0, "publish");
    const LATEST: Method<(), Option<u64>> = Method::new(B, 1, 0, "latest");
    const FORWARD: Method<(), Value> = Method::new(B, 1, 0, "forward");

    fn descriptor(reader: bool) -> Descriptor {
        let mut operations = vec![
            "inspect_message",
            "read",
            "direct",
            "save",
            "load",
            "crash",
            "slow",
            "who",
        ];
        operations.extend(if reader {
            vec![
                "publish",
                "invalid",
                "unscoped",
                "received",
                "no_return_write",
            ]
        } else {
            vec![
                "forward",
                "latest",
                "next",
                "available",
                "active",
                "respond",
                "no_status_write",
                "indirect_state",
                "schedule",
                "release",
                "completion",
            ]
        });
        Descriptor {
            id: if reader { A } else { B }.into(),
            major: 1,
            minor: 1,
            client_crate: None,
            operations: operations.into_iter().map(String::from).collect(),
        }
    }

    pub fn worker(grants: EffectiveGrants) -> Result<(), Error> {
        let reader = grants.allows("streaming.events", 1, "publish.test.status");
        let services = private()?;
        let mut cursor = Cursor::default();
        let mut scheduled = None;
        let completion = Arc::new(Mutex::new(Value::Null));
        worker::publish(descriptor(reader), move |inv, decision| {
            let value = match inv.operation.as_str() {
                "who" => json!(inv.caller),
                "inspect_message" => {
                    if inv.payload == "0" {
                        json!("x".repeat(8192))
                    } else {
                        json!({
                            "caller": inv.caller,
                            "file": services.read_file("input").is_ok(),
                            "state": services.put("test", b"value").is_ok(),
                            "topic": RESPONSE.publish(services, &true).is_ok(),
                            "forward": READ.call(services, &()).is_ok(),
                        })
                    }
                }
                "respond" => json!(RESPONSE.publish(services, &true).is_ok()),
                "received" => json!(RESPONSE.latest(services).ok().flatten().map(|e| e.payload)),
                "no_return_write" => json!(RESPONSE.publish(services, &false).is_err()),
                "no_status_write" => json!(STATUS.publish(services, &42).is_err()),
                "schedule" => {
                    scheduled = READ.defer(services, &()).ok();
                    // Early execution cannot take a pending request.
                    json!(scheduled.is_some_and(|id| matches!(
                        READ.run_deferred(services, id),
                        Err(InterfaceError::Busy)
                    )))
                }
                "release" => {
                    let id = scheduled.take().unwrap();
                    let result = completion.clone();
                    let _ = thread::spawn(move || {
                        let until = Instant::now() + WAIT;
                        let reply = loop {
                            match READ.run_deferred(services, id) {
                                Err(InterfaceError::Busy) if Instant::now() < until => {
                                    thread::sleep(Duration::from_millis(2))
                                }
                                other => break other.and_then(|report| report.result),
                            }
                        };
                        let replay = READ.run_deferred(services, id);
                        *result.lock().unwrap() = json!({
                            "reached": reply.is_ok(), "data": reply.ok().flatten(),
                            "replayed": replay.is_ok(),
                        });
                    });
                    json!(true)
                }
                "completion" => completion.lock().unwrap().clone(),
                "direct" => json!(fs::read(inv.decode::<String>()?).is_ok()),
                "read" => json!(
                    services
                        .read_file("input")
                        .ok()
                        .and_then(|v| String::from_utf8(v).ok())
                ),
                "save" => json!(services.put("key", b"private").is_ok()),
                "load" => json!(services.get("key").ok().flatten().is_some()),
                "indirect_state" => json!(
                    Method::<(), bool>::new(A, 1, 0, "load")
                        .call(services, &())
                        .ok()
                ),
                "forward" => {
                    let who = Method::<(), String>::new(A, 1, 0, "who")
                        .call(services, &())
                        .ok();
                    let bytes = READ.call(services, &());
                    json!({"reached":bytes.is_ok(), "data":bytes.ok().flatten(), "as":who})
                }
                "publish" => json!(STATUS.publish(services, &inv.decode()?).is_ok()),
                "invalid" => json!(
                    services
                        .invoke(
                            &Requirement::new("streaming.events", 1, 0),
                            "publish.test.status",
                            "\"not a number\""
                        )
                        .is_ok()
                ),
                "unscoped" => json!(
                    thread::spawn(move || services.read_file("input").is_ok())
                        .join()
                        .unwrap()
                ),
                "available" => json!([
                    READ.available(services).unwrap_or(false),
                    Method::<(), ()>::new(A, 1, 2, "read")
                        .available(services)
                        .is_ok(),
                    Method::<(), ()>::new(A, 1, 0, "save")
                        .available(services)
                        .unwrap_or(false)
                ]),
                "latest" => json!(STATUS.latest(services).ok().flatten().map(|e| e.payload)),
                "active" => json!(TRUSTED.latest(services).ok().flatten().map(|e| e.payload)),
                "next" => json!(
                    STATUS
                        .next(services, &mut cursor)
                        .ok()
                        .flatten()
                        .map(|r| (r.event.payload, r.missed))
                ),
                "slow" => {
                    let _ = STATUS.publish(services, &77);
                    thread::sleep(Duration::from_millis(350));
                    json!(true)
                }
                "crash" => std::process::exit(17),
                _ => unreachable!(),
            };
            Ok(decision.fulfill(worker::encode(&value)?))
        })?;
        Ok(())
    }

    fn pin(path: &Path) -> Value {
        json!({"path":path,"sha256":format!("{:x}", Sha256::digest(fs::read(path).unwrap()))})
    }
    fn op(id: &str, method: &str) -> Value {
        json!({"interface":id,"major":1,"operation":method})
    }
    fn deploy(dir: &Path, second: Option<&Path>, private: bool) -> Result<Value, Error> {
        let file = dir.join("a");
        let installed = dir.join("example.worker");
        if !installed.exists() {
            fs::copy(std::env::current_exe()?, &installed)?;
        }
        let image = pin(&installed);
        let mut installations = vec![];
        for reader in [true, false] {
            let id = if reader { "reader" } else { "panel" };
            let mut grants = if reader {
                vec![
                    op("streaming.events", "publish.test.status"),
                    op("streaming.events", "read.test.return"),
                ]
            } else {
                vec![
                    op("streaming.events", "read.test.status"),
                    op("streaming.events", "read.test.active"),
                    op("streaming.events", "publish.test.return"),
                    op(A, "read"),
                    op(A, "load"),
                    op(A, "who"),
                    op(B, "schedule"),
                ]
            };
            grants.push(op("streaming.worker", "state"));
            let path = if reader { Some(file.as_path()) } else { second };
            let files = if let Some(path) = path {
                grants.push(op("streaming.worker", "file.read.input"));
                vec![json!({"name":"input","path":path,"access":"read"})]
            } else {
                vec![]
            };
            let d = descriptor(reader);
            let mut plugin = json!({"source":format!("https://github.com/example/{id}"),
                "version":"1.0.0","provides":{(d.id.clone()):"1.1.0"}});
            if !reader {
                plugin["optionalDependencies"] = json!({"https://github.com/example/reader":"^1"});
            }
            let manifest = dir.join(format!("{id}.json"));
            let mut optional = grants.clone();
            optional.push(op("streaming.worker", "network"));
            fs::write(
                &manifest,
                serde_json::to_vec(&json!({
                    "plugin":plugin, "kind":"worker","descriptor":d,"request":{"optional":optional}
                }))?,
            )?;
            let deferred = if reader {
                json!([])
            } else {
                json!([{"from":"schedule","effect":op(A,"read")}])
            };
            installations.push(json!({
                "deferred":deferred,
                "id":id,"revision":1, "image":image,"manifest":pin(&manifest), "entries":d.operations,
                "files":files,"approved":grants,"data":{"send_file_data":!private,"receive_file_data":!private}
            }));
        }
        Ok(
            json!({"version":1,"name":"session","installations":installations,
            "topics":[{"name":"test.status","schema":"integer","capacity":2},
                      {"name":"test.return","schema":"boolean","capacity":1},
                      {"name":"test.active","schema":"boolean","capacity":1,"active":"reader"}]}),
        )
    }
    fn save(dir: &Path, review: &Value) -> Result<PathBuf, Error> {
        let path = dir.join("review.json");
        fs::write(&path, serde_json::to_vec(review)?)?;
        Ok(path)
    }
    fn start(path: &Path) -> Result<Group, Error> {
        let proposal = inspect("fixture", path)?;
        let receipt = proposal.receipt().to_owned();
        proposal.launch(&receipt)
    }
    fn call(group: &Group, api: &'static str, name: &'static str) -> Value {
        group
            .call::<(), Value>(Method::new(api, 1, 0, name), &(), WAIT)
            .unwrap()
    }
    fn wait_started(group: &Group) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while group.call(LATEST, &(), WAIT).unwrap() != Some(77) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn release(group: &Group, reached: bool, data: Option<&str>) {
        assert_eq!(call(group, B, "release"), true);
        let until = Instant::now() + WAIT;
        let result = loop {
            thread::sleep(Duration::from_millis(12));
            let value = call(group, B, "completion");
            if !value.is_null() {
                break value;
            }
            assert!(Instant::now() < until);
        };
        assert_eq!(
            result,
            json!({"reached": reached, "data": data, "replayed":false})
        );
    }

    fn messages(root: &Path) -> Result<(), Error> {
        let mut plan = deploy(root, None, true)?;
        let target = &mut plan["installations"][1];
        target["approved"] = json!([]);
        target["deferred"] = json!([]);
        plan["message_ports"] = json!([{
            "id":"sample.client","contract":"session-hooks/1","image_sha256":"ab".repeat(32),
            "interface":B,"major":1,"method":"inspect_message"
        }]);
        let group = start(&save(root, &plan)?)?;
        let port = group.message_port(MessageIdentity {
            id: "sample.client".into(),
            contract: "session-hooks/1".into(),
            release: None,
            image_sha256: [0xab; 32],
            activation: 1,
        })?;
        assert_eq!(group.call(READ, &(), WAIT)?.as_deref(), Some("alpha"));
        let status = port
            .submit(r#"{"caller":"reader"}"#, WAIT)?
            .wait()?
            .result?;
        assert_eq!(
            serde_json::from_str::<Value>(&status)?,
            json!({
                "caller":"sample.client","file":false,"state":false,"topic":false,"forward":false,
            })
        );
        assert!(matches!(
            port.submit("0", WAIT)?.wait(),
            Err(InterfaceError::LimitExceeded)
        ));
        let late = port.submit("1", WAIT)?;
        group.revoke("panel")?;
        assert!(late.wait().is_err());
        assert!(!port.active());
        assert!(port.submit("1", WAIT).is_err());
        assert_eq!(group.call(READ, &(), WAIT)?.as_deref(), Some("alpha"));
        println!(
            "PASS application-bound pure message port, brokered caller, no state, file, peer or messaging authority, response bounds and withdrawal"
        );
        Ok(())
    }

    fn isolated_call(root: &Path) -> Result<(), Error> {
        const INSPECT: Method<(), Value> = Method::new(B, 1, 1, "inspect_message");
        let check = |plan: &Value, method| -> Result<Value, Error> {
            let projection = inspect("fixture", &save(root, plan)?)?;
            let receipt = projection.receipt().to_owned();
            projection.call_isolated(&receipt, method, &(), WAIT)
        };
        let mut plan = deploy(root, None, true)?;
        assert!(check(&plan, INSPECT).is_err());
        plan["installations"].as_array_mut().unwrap().remove(0);
        plan["topics"] = json!([]);
        let entry = &mut plan["installations"][0];
        entry["deferred"] = json!([]);
        entry["approved"] = json!([]);
        entry["entries"] = json!(["inspect_message"]);
        assert_eq!(
            check(&plan, INSPECT)?,
            json!({"caller":"application","file":false,"state":false,"topic":false,"forward":false})
        );
        let path = root.join("review.json");
        assert!(
            inspect("fixture", &path)?
                .call_isolated("stale", INSPECT, &(), WAIT)
                .is_err()
        );
        for denied in [
            Method::new(A, 1, 0, "inspect_message"),
            Method::new(B, 1, 2, "inspect_message"),
            Method::new(B, 2, 0, "inspect_message"),
            Method::new(B, 1, 0, "read"),
        ] {
            assert!(check(&plan, denied).is_err());
        }
        for (key, value) in [
            ("approved", json!([op("streaming.worker", "state")])),
            ("entries", json!(["inspect_message", "who"])),
            ("data", json!({"send_file_data":true})),
            ("data", json!({"receive_file_data":true})),
        ] {
            let mut invalid = plan.clone();
            invalid["installations"][0][key] = value;
            inspect("fixture", &save(root, &invalid)?)?; // legal for a general group
            assert!(check(&invalid, INSPECT).is_err());
        }
        let mut topics = plan.clone();
        topics["topics"] = json!([{"name":"test.status","schema":"integer","capacity":2}]);
        inspect("fixture", &save(root, &topics)?)?;
        assert!(check(&topics, INSPECT).is_err());
        // A valid generic deployment with a pinned library adapter is also
        // unavailable to the dedicated one-shot worker path.
        let mut library = plan.clone();
        let manifest = root.join("panel.json");
        let mut body: Value = serde_json::from_slice(&fs::read(&manifest)?)?;
        body["kind"] = json!("library");
        fs::write(&manifest, serde_json::to_vec(&body)?)?;
        library["installations"][0]["manifest"] = pin(&manifest);
        library["adapter"] = pin(&root.join("example.worker"));
        let deployment = inspect("fixture", &save(root, &library)?)?;
        let receipt = deployment.receipt().to_owned();
        let error = deployment
            .call_isolated(&receipt, INSPECT, &(), WAIT)
            .unwrap_err();
        assert!(error.to_string().contains("no other authority"));
        println!(
            "PASS one isolated application entry, typed call only, no broker grants, library adapter or extra entry"
        );
        Ok(())
    }

    fn updates(root: &Path) -> Result<(), Error> {
        let plan = deploy(root, None, false)?;
        let path = save(root, &plan)?;
        for candidate in ["example.worker", "panel.json"] {
            let target = root.join(candidate);
            let original = fs::read(&target)?;
            let proposal = inspect("fixture", &path)?;
            let receipt = proposal.receipt().to_owned();
            let running = start(&path)?;
            assert_eq!(running.call(READ, &(), WAIT)?.as_deref(), Some("alpha"));
            // Same path and length, different installed bytes. The process
            // still owns only the old snapshot. Its grants must retire too.
            let mut modified = original.clone();
            modified[0] ^= 1;
            fs::write(&target, modified)?;
            assert!(proposal.launch(&receipt).is_err());
            assert!(running.call(READ, &(), WAIT).is_err());
            assert!(inspect("fixture", &path).is_err());
            fs::write(&target, original)?;
            assert!(running.call(READ, &(), WAIT).is_err());
            assert_eq!(
                start(&path)?.call(READ, &(), WAIT)?.as_deref(),
                Some("alpha")
            );
        }
        println!(
            "PASS installed image and manifest updates before launch and during execution, fresh restart required"
        );
        Ok(())
    }

    pub fn verify() -> Result<(), Error> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let a = root.join("a");
        let b = root.join("b");
        fs::write(&a, b"alpha")?;
        fs::write(&b, b"beta")?;
        isolated_call(root)?;
        messages(root)?;
        updates(root)?;
        let mut review = deploy(root, None, false)?;
        let path = save(root, &review)?;
        let pin = inspect("fixture", &path)?.receipt().to_owned();
        assert!(inspect("different", &path)?.launch(&pin).is_err());
        assert!(inspect("fixture", &path)?.launch("forged").is_err());
        let g = start(&path)?;
        let other = start(&path)?;
        for api in [A, B] {
            assert!(!g.call::<PathBuf, bool>(Method::new(api, 1, 0, "direct"), &a, WAIT)?);
        }
        assert_eq!(g.call(READ, &(), WAIT)?.as_deref(), Some("alpha"));
        assert!(call(&g, B, "read").is_null());
        assert_eq!(call(&g, A, "unscoped"), false);
        assert_eq!(call(&g, B, "available"), json!([true, false, false]));
        assert_eq!(
            g.call(FORWARD, &(), WAIT)?,
            json!({"reached":true,"as":"panel","data":null})
        );
        assert_eq!(call(&g, A, "save"), true);
        assert_eq!(call(&g, A, "load"), true);
        assert_eq!(call(&g, B, "load"), false);
        assert_eq!(call(&g, B, "indirect_state"), false);
        assert_eq!(call(&other, A, "load"), false);
        assert_eq!(call(&g, A, "invalid"), false);
        assert_eq!(call(&g, A, "no_return_write"), true);
        assert_eq!(call(&g, B, "no_status_write"), true);
        assert!(call(&g, A, "received").is_null());
        assert_eq!(call(&g, B, "respond"), true);
        assert_eq!(call(&g, A, "received"), true);
        assert!(call(&other, A, "received").is_null());
        for sample in [9, 12, 18] {
            assert!(g.call(PUBLISH, &sample, WAIT)?);
        }
        assert_eq!(g.call(LATEST, &(), WAIT)?, Some(18));
        assert_eq!(call(&g, B, "next"), json!([12, 1]));
        assert_eq!(call(&g, B, "next"), json!([18, 0]));
        assert_eq!(other.call(LATEST, &(), WAIT)?, None);
        assert_eq!(call(&g, B, "active"), true);
        println!(
            "PASS real isolated A/B, OS denial, read, scope, state, authenticated call chain, optional version, two-way scoped typed topics, loss and cross-session isolation"
        );

        // Cancel a typed method while its destination is occupied. A later
        // call on the same FIFO is the barrier proving the queue has drained.
        let slow = Method::<(), bool>::new(A, 1, 0, "slow");
        let barrier = other.submit_method(slow, &(), WAIT)?;
        wait_started(&other);
        let mut publish = other.submit_method(PUBLISH, &51, WAIT)?;
        assert!(publish.try_take().is_none());
        publish.cancel();
        drop(other.submit_method(PUBLISH, &52, WAIT)?);
        assert!(barrier.wait()?.result?);
        assert_eq!(call(&other, A, "who"), "application");
        assert_eq!(other.call(LATEST, &(), WAIT)?, Some(77));
        assert!(other.call(PUBLISH, &53, WAIT)?);
        assert_eq!(other.call(LATEST, &(), WAIT)?, Some(53));
        println!(
            "PASS typed cancellation and drop suppressed queued publications without retiring the peer"
        );

        assert_eq!(call(&other, B, "schedule"), true);
        release(&other, true, None);
        assert_eq!(call(&g, B, "schedule"), true);
        // Queue behind an observed in-flight operation. Watch actual reads
        // independently of what the worker and broker report.
        let slow = g.submit(&READ.requirement(), "slow", "null", WAIT)?;
        wait_started(&g);
        #[cfg(target_os = "linux")]
        let watch = {
            use rustix::fs::inotify::*;
            let fd = init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?;
            add_watch(&fd, &a, WatchFlags::ACCESS)?;
            fd
        };
        let mut pending = Vec::new();
        for _ in 0..16 {
            pending.push(g.submit(&READ.requirement(), "read", "null", WAIT)?);
        }
        assert!(matches!(
            g.submit(&READ.requirement(), "read", "null", WAIT),
            Err(InterfaceError::Busy)
        ));
        assert!(pending[0].try_take().is_none());
        pending.pop().unwrap().cancel();
        g.revoke("reader")?;
        release(&g, false, None);
        assert!(g.call(READ, &(), WAIT).is_err());
        assert!(slow.wait().is_err());
        for read in pending {
            assert!(read.wait().is_err());
        }
        #[cfg(target_os = "linux")]
        {
            let mut buf = [0; 512];
            assert_eq!(
                rustix::io::read(&watch, &mut buf[..]),
                Err(rustix::io::Errno::WOULDBLOCK)
            );
            assert_eq!(other.call(READ, &(), WAIT)?.as_deref(), Some("alpha"));
            assert!(rustix::io::read(&watch, &mut buf[..])? > 0);
        }
        assert_eq!(g.call(LATEST, &(), WAIT)?, None);
        assert!(call(&g, B, "active").is_null());
        assert_eq!(call(&g, B, "available"), json!([false, false, false]));
        assert_eq!(other.call(READ, &(), WAIT)?.as_deref(), Some("alpha"));
        drop((g, other));
        println!(
            "PASS cancellation, saturated queue, revoke with pending reads, per-activation withdrawal, stale event pruning"
        );

        for (path_b, own, allowed) in [(&b, "beta", None), (&a, "alpha", Some("alpha"))] {
            let review = deploy(root, Some(path_b), false)?;
            let g = start(&save(root, &review)?)?;
            assert_eq!(call(&g, B, "read"), own);
            assert_eq!(call(&g, B, "schedule"), true);
            release(&g, true, allowed);
            assert_eq!(
                g.call(FORWARD, &(), WAIT)?,
                json!({"reached":true,"as":"panel","data":allowed})
            );
        }
        println!(
            "PASS identical file aliases, different scoped resources denied, matching approved resources permitted"
        );

        let mut ordinary = deploy(root, None, false)?;
        ordinary["installations"][1]["deferred"] = json!([]);
        let g = start(&save(root, &ordinary)?)?;
        assert_eq!(call(&g, B, "schedule"), false);
        drop(g);
        ordinary["installations"][1]["deferred"] =
            json!([{"from":"schedule", "effect":op("streaming.worker","state")}]);
        assert!(inspect("fixture", &save(root, &ordinary)?).is_err());
        println!(
            "PASS deferred peer requests need direct opt-in, preserve exact file scope and denial, expire on withdrawal and cannot replay"
        );

        let mut mixed = deploy(root, None, false)?;
        mixed["installations"][1]["data"]["receive_file_data"] = json!(false);
        let g = start(&save(root, &mixed)?)?;
        assert_eq!(g.call(READ, &(), WAIT)?.as_deref(), Some("alpha"));
        assert!(!g.call(PUBLISH, &25, WAIT)?);
        assert_eq!(g.call(LATEST, &(), WAIT)?, None);
        assert!(call(&g, B, "next").is_null());
        assert_eq!(call(&g, B, "active"), true);
        assert_eq!(g.call(FORWARD, &(), WAIT)?["reached"], false);
        drop(g);
        println!(
            "PASS file sender alone cannot publish, evict, or advance an uncleared subscriber's topic"
        );
        let locked = deploy(root, None, true)?;
        let g = start(&save(root, &locked)?)?;
        assert_eq!(g.call(READ, &(), WAIT)?.as_deref(), Some("alpha"));
        assert!(!g.call(PUBLISH, &25, WAIT)?);
        assert_eq!(call(&g, B, "schedule"), false);
        assert_eq!(g.call(LATEST, &(), WAIT)?, None);
        assert_eq!(call(&g, B, "active"), true);
        assert_eq!(g.call(FORWARD, &(), WAIT)?["reached"], false);
        // A public acknowledgement may still flow to the confidential reader.
        // Its only response to this peer is the broker's activation state.
        assert_eq!(call(&g, B, "respond"), true);
        assert_eq!(call(&g, A, "received"), true);
        drop(g);
        println!(
            "PASS confidential mode with independently computed active state and no arbitrary outgoing payload"
        );
        review = deploy(root, None, false)?;
        review["installations"][1]["approved"]
            .as_array_mut()
            .unwrap()
            .retain(|g| g["operation"] != "read.test.status");
        let g = start(&save(root, &review)?)?;
        assert!(g.call(PUBLISH, &7, WAIT)?);
        assert!(g.call(LATEST, &(), WAIT)?.is_none());
        assert!(
            g.call::<(), Value>(Method::new(A, 1, 0, "crash"), &(), WAIT)
                .is_err()
        );
        assert!(g.call(READ, &(), WAIT).is_err());
        assert_eq!(call(&g, B, "available"), json!([false, false, false]));
        drop(g);
        let g = start(&path)?;
        assert_eq!(g.call(READ, &(), WAIT)?.as_deref(), Some("alpha"));
        let short = g.submit(
            &READ.requirement(),
            "slow",
            "null",
            Duration::from_millis(25),
        )?;
        assert!(short.wait().is_err());
        thread::sleep(Duration::from_millis(180));
        assert!(g.call(READ, &(), WAIT).is_err());
        drop(g);
        let g = start(&path)?;
        let old = inspect("fixture", &path)?.receipt().to_owned();
        review["installations"][0]["revision"] = json!(2);
        save(root, &review)?;
        assert!(g.call(READ, &(), WAIT).is_err());
        assert!(inspect("fixture", &path)?.launch(&old).is_err());
        let old = inspect("fixture", &path)?.receipt().to_owned();
        drop(g);
        // A retiring Windows broker briefly retains a no-delete file handle.
        let until = Instant::now() + WAIT;
        loop {
            match fs::rename(&a, root.join("old")) {
                Ok(()) => break,
                Err(e)
                    if cfg!(windows)
                        && Instant::now() < until
                        && matches!(e.raw_os_error(), Some(5 | 32)) =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(e.into()),
            }
        }
        fs::write(&a, b"replacement")?;
        assert!(inspect("fixture", &path)?.launch(&old).is_err());
        review["installations"][0]["image"]["sha256"] = json!("0".repeat(64));
        save(root, &review)?;
        assert!(inspect("fixture", &path).is_err());
        println!(
            "PASS optional grants, crash, deadline, explicit restart, revision change, replacement inode and image pin invalidation"
        );
        Ok(())
    }
}
