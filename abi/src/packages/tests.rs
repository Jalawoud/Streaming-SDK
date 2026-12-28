use super::*;
use std::fs;

// Public test fixture for inert "example bytes", signed once offline.
const PEM: &str = "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAGW9Hmv4TPLxc2/NdKkbLEzjilRmpkOPthrqX0Hpw3Uc=\n-----END PUBLIC KEY-----\n";
const SIG: [u8; 64] = [
    170, 62, 25, 57, 146, 119, 253, 166, 201, 227, 83, 246, 131, 235, 58, 59, 228, 122, 207, 178,
    93, 37, 8, 105, 219, 88, 99, 190, 111, 245, 103, 110, 149, 96, 108, 198, 66, 27, 9, 196, 178,
    182, 234, 230, 169, 210, 160, 106, 31, 66, 154, 13, 255, 177, 108, 204, 188, 64, 230, 202, 114,
    206, 193, 14,
];
const DIGEST: &str = "5d27230d2a5f2e71fd9496d567494dc93262f101b4215046e18b0145ef121e41";

fn call(e: &mut Box<dyn Endpoint>, name: &str, body: Value) -> Value {
    parse(&e.call(name, &json(body).unwrap()).unwrap()).unwrap()
}

#[test]
fn verifies_pinned_images_and_forgets_stale_selection() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    let key = dir.join("public.pem");
    let image = dir.join("worker");
    let signature = dir.join("signature");
    fs::write(&key, PEM).unwrap();
    fs::write(&image, b"example bytes").unwrap();
    fs::write(&signature, SIG).unwrap();
    let config = json(
        json!({"files":{"id":"example","pinned_key":key,"executable":image,"signature":signature}}),
    )
    .unwrap();
    let mut ep = open(&config, None).unwrap();
    assert_eq!(call(&mut ep, "permissions.list", Value::Null), json!([]));
    assert_eq!(
        ep.call("permissions.decide_local", b"{}").unwrap_err().code,
        3
    );
    assert_eq!(
        ep.call("database.remove_module_data", b"null")
            .unwrap_err()
            .code,
        3
    );
    assert_eq!(
        call(&mut ep, "module.inspect_files", Value::Null)["artifact"],
        DIGEST
    );
    assert!(ep.call("module.metadata", b"").is_err());
    assert_eq!(
        call(&mut ep, "module.verify_files", Value::Null)["artifact"],
        DIGEST
    );
    let dep = json!({"id":"linux.vibeshine-drm","requirement":"optional"});
    call(&mut ep, "database.record_driver_dependencies", json!([dep]));
    assert_eq!(
        call(&mut ep, "database.driver_dependencies", Value::Null)[0]["dependency"],
        dep
    );
    fs::write(image, b"changed").unwrap();
    assert!(ep.call("module.verify_files", b"").is_err());
    assert!(ep.call("module.metadata", b"").is_err());
    let bytes = [SIG.as_slice(), b"example bytes"].concat();
    ep.call("module.verify", &bytes).unwrap();
    assert_eq!(
        call(&mut ep, "module.metadata", Value::Null)["artifact"],
        DIGEST
    );
    assert!(
        ep.call("module.package", b"{\"version\":1,\"drivers\":[]}\nbytes")
            .unwrap()
            .starts_with(b"bytes")
    );
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn signed_selection_and_wrong_image_recovery() {
    let t = tempfile::tempdir().unwrap();
    let dir = t.path();
    let file = dir.join("bundle.json");
    fs::write(dir.join("publisher.pem"), PEM).unwrap();
    fs::write(&file,json(json!({"pinned_key":"publisher.pem","updates":{"version":"1.0.0","repository":"example/tool","directory":"data"}})).unwrap()).unwrap();
    let mut ep = open(
        &json(json!({"bundle":{"id":"example","config":file}})).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(call(&mut ep, "update.bundle", Value::Null)["id"], "example");
    let release = json!({"version":"1.0.1","sha256":DIGEST,"proof":"fa74dfb45015fce13a74ea4dd4dec97418b16a9b549badded5c7af6e1421e53683498d27d128cf41a9822392a691aa356a6edc4eea6d8245e15f9d44959b0500"});
    assert_eq!(
        call(&mut ep, "update.verify_release", release.clone())["version"],
        "1.0.1"
    );
    assert!(ep.call("update.verify_release", b"{}").is_err());
    assert!(ep.call("update.newer", b"").is_err());
    call(&mut ep, "update.verify_release", release);
    assert!(ep.call("update.stage", b"wrong image").is_err());
    ep.call("update.stage", b"example bytes").unwrap();
    assert_eq!(
        call(&mut ep, "update.downloaded", Value::Null)["version"],
        "1.0.1"
    );
    call(&mut ep, "update.install", Value::Null);
    let installed = call(&mut ep, "update.installed_bundle", Value::Null);
    assert_eq!(
        fs::read(installed.as_str().unwrap()).unwrap(),
        b"example bytes"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn graph_binds_caller_and_checks_grants_before_callback() {
    let t = tempfile::tempdir().unwrap();
    let file = t.path().join("session.json");
    let mut graph = json!({"providers":[{"builtin":"demo","interface":"example.math","major":1}]});
    if fs::read_to_string("/proc/self/status")
        .unwrap()
        .lines()
        .any(|s| s.starts_with("Uid:\t0\t"))
    {
        graph["worker_account"] = json!({"uid":65534,"gid":65534});
    }
    fs::write(&file, json(graph).unwrap()).unwrap();
    let config = json!({"session":{"path":file,"caller":"hostapp","grants":[{"interface":"example.math","major":1,"operation":"inc"}],
        "builtins":[{"name":"demo","init":true,"descriptor":{"id":"example.math","major":1,"minor":0,"operations":["inc","skip"]}}]}});
    let peer = Peer::new(|method, input| {
        let v: Value = parse(input)?;
        if method == "demo.worker.run" {
            assert_eq!(v["id"], "example.math");
            assert_eq!(service("worker.cancelled", b"")?, b"false");
            return json(());
        }
        assert_eq!(method, "demo.provider.call");
        assert_eq!(v["caller"], "builtin:hostapp");
        assert_eq!(v["operation"], "inc");
        let nested =
            br#"{"interface":{"id":"example.math","major":1,"min_minor":0},"operation":"inc"}"#;
        let result: Value = parse(&service("call", nested)?)?;
        assert!(result.get("Err").is_some());
        json(json!({
            "decision":{"disposition":"Fulfilled"},
            "result":{"Ok":v["input"].as_u64().unwrap()+1}
        }))
    });
    let mut ep = open(&json(config).unwrap(), Some(peer)).unwrap();
    assert_eq!(
        call(&mut ep, "session.release_lock", Value::Null),
        json!({})
    );
    call(&mut ep, "session.load", Value::Null);
    let request = |op: &str| json!({"interface":{"id":"example.math","major":1,"min_minor":0},"operation":op,"input":41});
    assert!(
        call(&mut ep, "session.service.call", request("skip"))
            .get("Err")
            .is_some()
    );
    assert_eq!(
        call(&mut ep, "session.service.call", request("inc")),
        json!({"Ok":42})
    );
    call(&mut ep, "session.close", Value::Null);
    assert!(
        ep.call("session.provider_owner", br#"["example.math",1]"#)
            .is_err()
    );
}

#[test]
fn operator_enables_delayed_database_creation_and_bounded_manifest_reads() {
    let temp = tempfile::tempdir().unwrap();
    let db = temp.path().join("operator.db");
    let worker = temp.path().join("worker");
    let manifest = temp.path().join("manifest.json");
    fs::write(&worker, b"fixture").unwrap();
    let raw = b"{\r\n  \"version\": 3,\r\n  \"drivers\": []\r\n}";
    fs::write(&manifest, raw).unwrap();
    let files = json!({"executable":worker});
    let mut admin = open(
        &json(json!({"local_operator":true,"files":files})).unwrap(),
        None,
    )
    .unwrap();
    let mut regular = open(&json(json!({"files":files})).unwrap(), None).unwrap();
    assert_eq!(
        regular
            .call("database.open", &json(&db).unwrap())
            .unwrap_err()
            .code,
        3
    );
    assert!(regular.share("protected_core").is_err());
    assert!(regular.share("protected_builtin").is_err());
    assert!(admin.share("protected_builtin").is_err());
    assert!(admin.call("module.verify_files", b"").is_err());
    assert!(!db.exists());
    call(&mut admin, "database.open", json!(db));
    assert!(db.exists());
    assert_eq!(
        admin
            .call("database.open", &json(db).unwrap())
            .unwrap_err()
            .code,
        3
    );
    let read = json(json!({"path":manifest,"limit":raw.len()})).unwrap();
    assert_eq!(regular.call("file.read", &read).unwrap_err().code, 3);
    assert_eq!(admin.call("file.read", &read).unwrap(), raw);
    assert!(
        admin
            .call(
                "file.read",
                &json(json!({"path":manifest,"limit":1})).unwrap()
            )
            .is_err()
    );
    let packed = regular
        .call("module.package_files", &json(&manifest).unwrap())
        .unwrap();
    assert_eq!(
        packed,
        regular.call("module.package_files", b"null").unwrap()
    );
    assert_eq!(
        packed,
        sdk::package_worker(b"fixture".to_vec(), raw).unwrap()
    );
    assert_eq!(
        regular.call("module.run_protected", b"").unwrap_err().code,
        3
    );
    assert_eq!(
        regular.call("protected.serve_core", b"0").unwrap_err().code,
        3
    );
    assert_eq!(
        regular
            .call("protected.serve_module", b"{}")
            .unwrap_err()
            .code,
        3
    );
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn invalid_operator_pins_never_create_databases() {
    let t = tempfile::tempdir().unwrap();
    let db = t.path().join("none.db");
    let mut config = json!({"local_operator":true,"database":db,"session":{"path":t.path().join("no.json"),"startup_args":["--trust-root-plugin","bad"]}});
    assert!(open(&json(&config).unwrap(), None).is_err());
    config["local_operator"] = json!(false);
    config["session"]["startup_args"] = json!(["--trust-root-plugin", "a".repeat(64)]);
    assert!(open(&json(config).unwrap(), None).is_err());
    assert!(!db.exists());
}

#[test]
fn trusted_statements_and_builtin_records_share_rollback() {
    let config = json!({"builtin":{"id":"demo","tables":["metrics","worker_permissions","module_records"],"statements":{
        "create":"CREATE TABLE metrics (id INTEGER PRIMARY KEY,value BLOB)",
        "index":"CREATE INDEX metrics_value ON metrics(value)",
        "insert":"INSERT INTO metrics(id,value) VALUES (?1,?2)",
        "schema":"SELECT * FROM sqlite_master",
        "reindex":"REINDEX metrics_value",
        "rows":"SELECT id,value FROM metrics ORDER BY id",
        "protected":"SELECT * FROM worker_permissions",
        "private":"SELECT * FROM module_records",
        "commit":"COMMIT",
        "bad":"SELECT 1; SELECT 2;",
        "pragma":"PRAGMA journal_mode",
        "attach":"ATTACH ':memory:' AS other"
    }}});
    let mut ep = open(&json(config).unwrap(), None).unwrap();
    let init = "database.initialize_builtin";
    let read = "database.read_builtin";
    let run = |name: &str| json!({"op":"sql","name":name});
    let insert = |n| json!({"op":"sql","name":"insert","params":[n,[255,0]]});
    let put = |n| json!({"op":"put","key":"version","value":[n]});
    call(
        &mut ep,
        init,
        json!({"steps":[run("create"),run("index"),insert(1),put(1)]}),
    );
    for name in [
        "protected",
        "private",
        "schema",
        "reindex",
        "commit",
        "pragma",
        "attach",
        "bad",
        "missing",
    ] {
        let request = json(json!({"steps":[insert(2),put(2),run(name)]})).unwrap();
        assert!(ep.call(init, &request).is_err(), "{name}");
    }
    assert!(
        ep.call(read, &json(json!({"steps":[insert(2)]})).unwrap())
            .is_err()
    );
    assert_eq!(
        call(&mut ep, read, json!({"steps":[run("rows")]})),
        json!([[[1, [255, 0]]]])
    );
    assert_eq!(
        call(&mut ep, "database.store.get", json!("version")),
        json!([1])
    );
    call(&mut ep, init, json!({"steps":[insert(2),put(2)]}));
    assert_eq!(
        call(&mut ep, "database.store.get", json!("version")),
        json!([2])
    );
    assert_eq!(
        call(&mut ep, "database.store.list", json!("v")),
        json!(["version"])
    );
    call(
        &mut ep,
        "database.store.apply",
        json!({"checks":[{"key":"version","expected":[2]}],"changes":[{"Delete":{"key":"version"}}]}),
    );
    assert_eq!(
        call(&mut ep, "database.store.get", json!("version")),
        Value::Null
    );
}

#[test]
fn callback_can_migrate_atomically_but_cannot_commit_after_failed_step() {
    let peer = Peer::new(|method, input| {
        assert_eq!(method, "database.initialize_builtin");
        let pre: Vec<Value> = parse(input)?;
        let key = br#"{"op":"get","key":"version"}"#;
        assert_eq!(service("database.step", key)?, b"null");
        service(
            "database.step",
            br#"{"op":"put","key":"version","value":[2]}"#,
        )?;
        if !pre.is_empty() {
            assert!(service("database.step", br#"{"op":"sql","name":"undeclared"}"#).is_err());
        }
        Ok(b"42".to_vec())
    });
    let mut ep = open(br#"{"builtin":{"id":"demo"}}"#, Some(peer)).unwrap();
    let attempted = br#"{"callback":true,"steps":[{"op":"get","key":"version"}]}"#;
    assert!(ep.call("database.initialize_builtin", attempted).is_err());
    assert!(service("database.step", b"{}").is_err());
    assert_eq!(
        call(
            &mut ep,
            "database.initialize_builtin",
            json!({"callback":true})
        ),
        42
    );
    assert_eq!(
        call(&mut ep, "database.store.get", json!("version")),
        json!([2])
    );
}

#[test]
fn permission_validation_keeps_duplicate_fields_and_local_consent_distinct() {
    let mut ep = open(b"{}", None).unwrap();
    let valid = br#"{"owner":"a","artifact":"b","scope":"c","revision":1,"action":"approve"}"#;
    let duplicate=br#"{"owner":"a","artifact":"b","scope":"c","revision":1,"action":"deny","action":"approve"}"#;
    assert_eq!(ep.call("permissions.validate", valid).unwrap(), b"null");
    assert!(ep.call("permissions.validate", duplicate).is_err());
    assert_eq!(
        ep.call("permissions.approve_root", valid).unwrap_err().code,
        3
    );
    assert!(ep.call("permissions.decide", valid).is_err());
    assert_eq!(call(&mut ep, "permissions.list", Value::Null), json!([]));
}

#[test]
fn database_sharing_keeps_records_without_transferring_operator_access() {
    let db = {
        let mut source = open(br#"{"local_operator":true,"builtin":{"id":"demo"}}"#, None).unwrap();
        call(
            &mut source,
            "database.initialize_builtin",
            json!({"steps":[{"op":"put","key":"value","value":[7]}]}),
        );
        assert!(source.share("local_operator").is_err());
        source.share("database").unwrap()
    };
    std::thread::spawn(move || {
        let mut ep = with_shared(&[db], || {
            assert!(open(br#"{"database":"elsewhere"}"#, None).is_err());
            open(br#"{"builtin":{"id":"demo"}}"#, None).unwrap()
        });
        call(&mut ep, "database.initialize_builtin", json!({}));
        assert_eq!(
            call(&mut ep, "database.store.get", json!("value")),
            json!([7])
        );
        assert_eq!(
            ep.call("permissions.decide_local", b"{}").unwrap_err().code,
            3
        );
    })
    .join()
    .unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn encoder_pin_only_selects_updates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("encoder.json");
    let mut config = json!({"package":{"id":"example","pinned_key":"publisher.pem","signature":"worker.sig","executable":"worker"}});
    fs::write(&path, json(&config).unwrap()).unwrap();
    let mut ep = open(&json(json!({"encoder_config":path})).unwrap(), None).unwrap();
    assert_eq!(call(&mut ep, "update.configured", Value::Null), Value::Null);
    assert_eq!(ep.call("module.configured", b"").unwrap_err().code, 3);
    config["package"]["id"] = json!("streaming.encode");
    fs::write(path, json(config).unwrap()).unwrap();
    assert!(ep.call("update.configured", b"").is_err());
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn live_graph_imports_the_host_network_audit_only_when_shared() {
    let mut network = crate::network::open(b"{}", None).unwrap();
    let config = br#"{"session":{"path":"session.json"}}"#;
    let mut local = open(config, None).unwrap();
    let mut linked = with_shared(&[network.share("network").unwrap()], || {
        open(config, None).unwrap()
    });
    let denied = call(
        &mut network,
        "connect_tcp",
        json!({"address":"127.0.0.1:9","purpose":"status"}),
    );
    assert_eq!(denied["status"], "denied");
    drop(network);
    let events = call(&mut linked, "session.audit", Value::Null);
    assert_eq!(events[0]["audit_id"], denied["audit_id"]);
    assert_eq!(events[0]["plugin"], "unprovisioned");
    assert_eq!(call(&mut local, "session.audit", Value::Null), json!([]));
}
