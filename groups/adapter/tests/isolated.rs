//! Compile each native library once. Only these test-authored fixtures are
//! also opened in the test process. Production always uses the SDK supervisor.
#[path = "support/closing.rs"]
mod closing;
#[path = "support/contract.rs"]
mod contract;
#[cfg(feature = "trusted-embedding")]
#[path = "support/embedding.rs"]
mod embedding;
#[path = "../src/ffi.rs"]
mod ffi;
#[path = "../src/image.rs"]
mod image;
#[path = "../src/isolated.rs"]
mod isolated;
#[path = "support/port.rs"]
mod port;
#[path = "support/profile.rs"]
mod profile;
#[path = "../src/services.rs"]
mod services;
#[path = "../src/unit.rs"]
mod unit;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    time::Duration,
};
use streaming_host_sdk::{
    interfaces::{
        InterfaceError, Method, Requirement,
        extensions::Topic,
        worker::{CallId, Invocation},
    },
    logging::Logger,
    outcome::Completion,
    privileges::{EffectiveGrants, FileAction, Level, Operation},
};
use streaming_plugin_groups::{Error, Group, inspect};
use tempfile::TempDir;

const METER: &str = "example.meter";
const PANEL: &str = "example.panel";
const STATUS: Topic<u8> = Topic::new("example.status");
const METER_METHODS: &[&str] = &["sample", "double", "read", "remember", "recall"];
const PANEL_METHODS: &[&str] = &["show", "forward", "status", "next", "read", "recall"];
const TIMEOUT: Duration = Duration::from_secs(5);
const DOUBLE: Method<u8, u8> = Method::new(METER, 1, 1, "double");
const READ: Method<(), Option<String>> = Method::new(METER, 1, 1, "read");

fn library(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
        .with_extension(std::env::consts::DLL_EXTENSION)
}

fn compile(dir: &Path, name: &str) -> Result<(), Error> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = if matches!(name, "contract" | "closing" | "count_meter" | "count_panel") {
        root.join("tests/support").join(format!("{name}.c"))
    } else {
        root.join("examples").join(format!("{name}.c"))
    };
    let include = root.join("include");
    let target = library(dir, name.strip_prefix("count_").unwrap_or(name));
    #[cfg(target_os = "linux")]
    let status = Command::new("cc")
        .current_dir(dir)
        .args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-Wpedantic",
            "-shared",
            "-fPIC",
            "-fvisibility=hidden",
            "-I.",
            "-I",
        ])
        .arg(include)
        .arg(source)
        .arg("-o")
        .arg(target)
        .status()?;
    #[cfg(all(windows, target_env = "gnu"))]
    let status = Command::new("gcc.exe")
        .current_dir(dir)
        .args(["-std=c11", "-shared", "-static-libgcc", "-I.", "-I"])
        .arg(include)
        .arg(source)
        .arg("-o")
        .arg(target)
        .status()?;
    #[cfg(all(windows, not(target_env = "gnu")))]
    let status = Command::new("cl.exe")
        .current_dir(dir)
        .args([
            "/nologo",
            "/std:c11",
            "/LD",
            "/MT",
            "/D_CRT_SECURE_NO_WARNINGS",
            "/I.",
            "/I",
        ])
        .arg(include)
        .arg(source)
        .arg(format!("/Fe:{}", target.display()))
        .status()?;
    assert!(status.success(), "could not build the {name} example");
    Ok(())
}

fn pin(path: &Path) -> Value {
    let digest = Sha256::digest(fs::read(path).unwrap());
    json!({"path": path, "sha256": format!("{digest:x}")})
}

struct Fixture {
    directory: TempDir,
    adapter: Value,
}

impl Fixture {
    fn new() -> Result<Self, Error> {
        Self::with_examples(["meter", "panel"])
    }

    fn with_examples(names: [&str; 2]) -> Result<Self, Error> {
        let directory = tempfile::tempdir()?;
        for name in names {
            compile(directory.path(), name)?;
        }
        // Cargo may hard-link its artifact. Install a separate immutable
        // candidate before pinning, just as a distributor would.
        let installed = directory.path().join(format!(
            "streaming-peer-worker{}",
            std::env::consts::EXE_SUFFIX
        ));
        fs::copy(env!("CARGO_BIN_EXE_streaming-peer-worker"), &installed)?;
        let adapter = pin(&installed);
        Ok(Self { directory, adapter })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn install(&self, name: &str, approved: &[Operation], file: Option<&Path>) -> Value {
        let (id, minor, operations, imports) = match name {
            "meter" => (METER, 1, METER_METHODS, json!({})),
            "panel" => (
                PANEL,
                0,
                PANEL_METHODS,
                json!({"https://github.com/example/meter":"^1"}),
            ),
            "contract" => (
                contract::ID,
                0,
                &["check"][..],
                json!({"https://github.com/example/meter":"^1"}),
            ),
            _ => panic!("unexpected fixture"),
        };
        let mut available = vec![
            Operation::method(DOUBLE),
            Operation::method(READ),
            Operation::publish(&STATUS),
            Operation::read(&STATUS),
            FileAction::Read.operation("input").unwrap(),
            Operation::private_storage()[1].clone(),
        ];
        if name == "contract" {
            available.extend([
                Operation::method(contract::CHECK),
                Operation::method(contract::UNKNOWN),
            ]);
        }
        let manifest = json!({
            "kind":"library",
            "plugin":{
                "source": format!("https://github.com/example/{name}"), "version":"1.0.0",
                "optionalDependencies": imports, "provides":{(id):format!("1.{minor}.0")}
            },
            "descriptor":{"id":id, "major":1, "minor":minor, "operations":operations},
            "request":{"optional":available}
        });
        let path = self.path(&format!("{name}.json"));
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let mut install = json!({
            "id":name, "revision":1, "manifest":pin(&path),
            "image":pin(&library(self.directory.path(), name)),
            "entries":operations, "approved":approved
        });
        if let Some(file) = file {
            install["files"] = json!([{"name":"input","access":"read","path":file}]);
        }
        install
    }

    fn review(&self, members: &[Value], share: bool) -> PathBuf {
        let mut review = json!({
            "version":1, "name":"example", "adapter":self.adapter, "installations":members,
            "topics":[{"name":"example.status","schema":"integer","capacity":2}]
        });
        if share {
            let unit = members.iter().map(|m| &m["id"]).collect::<Vec<_>>();
            review["share_memory_data_and_failure"] = json!([unit]);
        }
        let path = self.path("review.json");
        fs::write(&path, serde_json::to_vec(&review).unwrap()).unwrap();
        path
    }

    fn launch(&self, members: &[Value], share: bool) -> Result<Group, Error> {
        let proposal = inspect("example", &self.review(members, share))?;
        let count = proposal.summary()["processes"].as_array().unwrap().len();
        assert_eq!(count, if share { 1 } else { members.len() });
        // The fixture itself authored and pinned every allowed byte above.
        let receipt = proposal.receipt().to_owned();
        proposal.launch(&receipt)
    }

    fn trusted(&self, members: &[&str], grants: &[Operation]) -> Result<Rc<unit::Unit>, Error> {
        // This is a local integration-test comparison, never a launch mode.
        assert!(std::env::var_os(streaming_host_sdk::state::worker::PRIVATE_RPC_ENV).is_none());
        let files: Vec<_> = members
            .iter()
            .map(|name| library(self.directory.path(), name))
            .collect();
        Ok(unit::Unit::load(
            &files,
            EffectiveGrants::new(Level::User, 1, grants.to_vec())?,
            Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())),
        )?)
    }
}

fn call(group: &Group, id: &str, op: &str, value: Value) -> Value {
    let report = group
        .submit(&Requirement::new(id, 1, 0), op, &value.to_string(), TIMEOUT)
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(
        report.decision,
        streaming_host_sdk::outcome::Decision::fulfilled()
    );
    serde_json::from_str(&report.result.unwrap()).unwrap()
}

fn trusted_call(unit: &Rc<unit::Unit>, method: &str, payload: &str) -> Value {
    let request = Invocation {
        caller: "fixture".into(),
        operation: method.into(),
        payload: payload.into(),
    };
    // Test-only scope for the synchronous local comparison. No connection or
    // broker is installed in the test process.
    let report =
        CallId::new([0; 16]).run(|| Completion::run(|decision| unit.dispatch(request, decision)));
    assert_eq!(
        report.decision,
        streaming_host_sdk::outcome::Decision::fulfilled()
    );
    serde_json::from_str(&report.result.unwrap()).unwrap()
}

#[test]
fn identical_binaries_standalone_optional_and_one_reviewed_process() -> Result<(), Error> {
    let packages = Fixture::new()?;
    assert!(image::installed(0).is_err());
    assert!(image::installed(9).is_err());
    assert!(packages.trusted(&["meter", "meter"], &[]).is_err());
    assert!(
        packages
            .trusted(&["meter", "panel"], &Operation::private_storage())
            .is_err()
    );
    let meter = packages.install("meter", &[], None);
    let panel = packages.install("panel", &[], None);
    let reference = packages.trusted(&["meter"], &[])?;
    assert_eq!(reference.descriptor().id, METER);
    let alone = packages.launch(std::slice::from_ref(&meter), false)?;
    assert_eq!(
        call(&alone, METER, "double", json!(21)),
        trusted_call(&reference, "double", "21")
    );
    assert_eq!(call(&alone, METER, "sample", json!(25)), 25);
    assert_eq!(call(&alone, METER, "remember", json!(4)), false);
    assert_eq!(call(&alone, METER, "read", Value::Null), Value::Null);
    assert!(matches!(
        alone.submit(&Requirement::new(METER, 1, 2), "double", "1", TIMEOUT),
        Err(InterfaceError::IncompatibleVersion)
    ));
    let failed = alone
        .submit(&DOUBLE.requirement(), "double", "999", TIMEOUT)?
        .wait()?;
    assert!(failed.result.is_err());
    failed.decision.check_result(false)?;
    assert_eq!(alone.call(DOUBLE, &16, TIMEOUT)?, 32);
    drop(alone);
    let reference = packages.trusted(&["panel"], &[])?;
    let alone = packages.launch(std::slice::from_ref(&panel), false)?;
    assert_eq!(
        call(&alone, PANEL, "show", json!(21)),
        trusted_call(&reference, "show", "21")
    );
    assert_eq!(call(&alone, PANEL, "show", json!(21)), 21);
    assert_eq!(call(&alone, PANEL, "status", Value::Null), Value::Null);
    drop(alone);

    // Optional dependency present, but no method or messaging grants.
    for shared in [false, true] {
        let denied = packages.launch(&[meter.clone(), panel.clone()], shared)?;
        assert_eq!(call(&denied, PANEL, "show", json!(21)), 21);
        assert_eq!(call(&denied, METER, "sample", json!(15)), 15);
        assert_eq!(call(&denied, PANEL, "status", Value::Null), Value::Null);
    }

    let grants = [
        Operation::method(DOUBLE),
        Operation::publish(&STATUS),
        Operation::read(&STATUS),
    ];
    let members = [
        packages.install("meter", &grants, None),
        packages.install("panel", &grants, None),
    ];
    let trusted = packages.trusted(&["meter", "panel"], &grants)?;
    assert_eq!(trusted.descriptor().id, "streaming.unit");
    let reference = trusted_call(&trusted, "v1_0_13.example.panel.show", "21");
    assert_eq!(reference, 42);
    for shared in [false, true] {
        let group = packages.launch(&members, shared)?;
        assert_eq!(call(&group, PANEL, "show", json!(21)), reference);
        assert_eq!(call(&group, PANEL, "status", Value::Null), Value::Null);
        for value in [17, 18, 19] {
            assert_eq!(call(&group, METER, "sample", json!(value)), value);
        }
        assert_eq!(call(&group, PANEL, "status", Value::Null), 19);
        assert_eq!(call(&group, PANEL, "next", Value::Null), 18);
        assert_eq!(call(&group, PANEL, "next", Value::Null), 19);
        assert_eq!(call(&group, PANEL, "next", Value::Null), Value::Null);
        group.revoke("meter")?;
        if shared {
            assert!(
                group
                    .submit(&Requirement::new(PANEL, 1, 0), "show", "2", TIMEOUT)
                    .is_err()
            );
        } else {
            assert_eq!(call(&group, PANEL, "show", json!(2)), 2);
            assert_eq!(call(&group, PANEL, "status", Value::Null), Value::Null);
        }
    }
    Ok(())
}

#[test]
fn separate_private_state_file_scope_and_file_data_review() -> Result<(), Error> {
    let fixture = Fixture::new()?;
    let alpha = fixture.path("alpha");
    let beta = fixture.path("beta");
    fs::write(&alpha, [0xaf, 0x05, 0xe1])?;
    fs::write(&beta, [0x92, 0x0a])?;
    let file = FileAction::Read.operation("input")?;
    let state = Operation::private_storage()[1].clone();
    let meter = fixture.install(
        "meter",
        &[file.clone(), state.clone(), Operation::publish(&STATUS)],
        Some(&alpha),
    );
    let panel = fixture.install(
        "panel",
        &[
            Operation::method(READ),
            Operation::method(DOUBLE),
            state,
            Operation::read(&STATUS),
        ],
        None,
    );

    // No file-derived messaging was approved. An authorized reader's
    // publication and arbitrary outgoing method replies must stay private.
    {
        let group = fixture.launch(&[meter.clone(), panel.clone()], false)?;
        assert_eq!(call(&group, METER, "read", Value::Null), "af05e1");
        assert_eq!(call(&group, METER, "sample", json!(44)), 44);
        assert_eq!(call(&group, PANEL, "status", Value::Null), Value::Null);
        assert_eq!(call(&group, PANEL, "show", json!(7)), 7);
        assert_eq!(call(&group, PANEL, "forward", Value::Null), Value::Null);
    }

    // Explicitly trust both examples for exchange. Even these wider messaging
    // grants cannot authorize a file read on behalf of another worker.
    let approve_exchange = |mut member: Value| {
        member["data"] = json!({"send_file_data":true,"receive_file_data":true});
        member
    };
    let pair = [approve_exchange(meter), approve_exchange(panel)];
    {
        let group = fixture.launch(&pair, false)?;
        assert_eq!(call(&group, METER, "remember", json!(33)), true);
        assert_eq!(call(&group, METER, "recall", Value::Null), 33);
        assert_eq!(call(&group, PANEL, "recall", Value::Null), Value::Null);
        assert_eq!(call(&group, METER, "sample", json!(44)), 44);
        assert_eq!(call(&group, PANEL, "status", Value::Null), 44);
        assert_eq!(call(&group, PANEL, "show", json!(7)), 14);
        assert_eq!(call(&group, METER, "read", Value::Null), "af05e1");
        assert_eq!(call(&group, PANEL, "read", Value::Null), Value::Null);
        assert_eq!(call(&group, PANEL, "forward", Value::Null), Value::Null);
        group.revoke("meter")?;
        assert!(group.call(READ, &(), TIMEOUT).is_err());
        assert_eq!(call(&group, PANEL, "forward", Value::Null), Value::Null);
    }
    {
        let restarted = fixture.launch(&pair, false)?;
        assert_eq!(call(&restarted, METER, "recall", Value::Null), Value::Null);
        assert_eq!(call(&restarted, PANEL, "status", Value::Null), Value::Null);
        assert_eq!(call(&restarted, METER, "read", Value::Null), "af05e1");
    }

    // Same operation names, same data authority, different file identities.
    let same_grants = [file, Operation::method(READ), Operation::method(DOUBLE)];
    let pair = [
        approve_exchange(fixture.install("meter", &same_grants, Some(&alpha))),
        approve_exchange(fixture.install("panel", &same_grants, Some(&beta))),
    ];
    assert!(inspect("example", &fixture.review(&pair, true)).is_err());
    {
        let scoped = fixture.launch(&pair, false)?;
        assert_eq!(call(&scoped, METER, "read", Value::Null), "af05e1");
        assert_eq!(call(&scoped, PANEL, "read", Value::Null), "920a");
        assert_eq!(call(&scoped, PANEL, "show", json!(9)), 18);
        assert_eq!(call(&scoped, PANEL, "forward", Value::Null), Value::Null);
    }

    // Positive control. The forwarded method is callable and succeeds only
    // when both approvals identify the same pinned file.
    let both = [
        pair[0].clone(),
        approve_exchange(fixture.install("panel", &same_grants, Some(&alpha))),
    ];
    for shared in [false, true] {
        let authorized = fixture.launch(&both, shared)?;
        assert_eq!(call(&authorized, PANEL, "forward", Value::Null), "af05e1");
    }
    Ok(())
}

#[test]
fn mismatched_library_version_cannot_hide_in_an_aggregate() -> Result<(), Error> {
    let fixture = Fixture::new()?;
    let mut meter = fixture.install("meter", &[], None);
    let panel = fixture.install("panel", &[], None);
    let path = fixture.path("meter.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
    manifest["descriptor"]["minor"] = json!(2);
    manifest["plugin"]["provides"][METER] = json!("1.2.0");
    fs::write(&path, serde_json::to_vec(&manifest)?)?;
    meter["manifest"] = pin(&path);
    for share in [false, true] {
        let path = fixture.review(&[meter.clone(), panel.clone()], share);
        let proposal = inspect("example", &path)?;
        let receipt = proposal.receipt().to_owned();
        let Err(error) = proposal.launch(&receipt) else {
            panic!("accepted an unverified version")
        };
        assert_eq!(
            error.downcast_ref::<InterfaceError>(),
            Some(&InterfaceError::InvalidContract),
            "{error}"
        );
    }
    Ok(())
}

#[test]
fn grouped_approvals_do_not_repair_missing_or_incompatible_imports() -> Result<(), Error> {
    let fixture = Fixture::new()?;
    let operations = [Operation::method(DOUBLE)];
    let meter = fixture.install("meter", &operations, None);
    let mut panel = fixture.install("panel", &operations, None);
    let path = fixture.path("panel.json");
    for imports in [json!({}), json!({"https://github.com/example/meter":"^2"})] {
        let mut manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
        manifest["plugin"]["optionalDependencies"] = imports;
        fs::write(&path, serde_json::to_vec(&manifest)?)?;
        panel["manifest"] = pin(&path);
        let pair = [meter.clone(), panel.clone()];
        assert!(inspect("example", &fixture.review(&pair, true)).is_err());
        let separate = fixture.launch(&pair, false)?;
        assert_eq!(call(&separate, PANEL, "show", json!(7)), 7);
    }
    Ok(())
}
