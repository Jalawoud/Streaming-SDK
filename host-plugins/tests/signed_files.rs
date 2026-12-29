//! Real session file aliases, pinned to host-selected temporary records.
//! Only the host sees the paths and input challenge before the worker starts.
#![cfg(any(target_os = "linux", windows))]
#[path = "fixtures/enrollment.rs"]
mod fixture;
use fixture::{decide, report};
use serde_json::json;
use std::{fs, path::Path};
use streaming_host_plugins::{
    Database, Error,
    permissions::{Action, Status},
    sdk::privileges::FileAction,
    session_config,
};

fn host(root: &Path) -> Result<(), Error> {
    let database = root.join("approvals.sqlite");
    let db = Database::open(&database)?;
    let input = root.join("input.dat");
    let output = root.join("output.dat");
    let alternate = root.join("other.dat");
    let config = root.join("graph.json");
    let mut challenge = [0u8; 24];
    getrandom::fill(&mut challenge)?;
    let mut expected = challenge;
    expected.reverse();
    fs::write(&input, challenge)?;
    fs::write(&output, b"unchanged")?;
    fs::write(&alternate, b"other")?;
    let read = FileAction::Read.operation("input")?;
    let write = FileAction::Write.operation("output")?;
    let actions = [read.clone(), write.clone()];
    let package =
        fixture::install_user_worker(root, "signed_files_worker", "fixture.files", &actions)?;
    let bind = |target: &Path| -> Result<(), Error> {
        let graph = json!({
            "providers":[],
            "files":[{"name":"input","path":input,"access":"read"},
                     {"name":"output","path":target,"access":"write"}],
            "consumers":[{"package":package,"grants":[]}]
        });
        #[cfg(target_os = "linux")]
        let graph = if rustix::process::geteuid().is_root() {
            let mut selected = graph;
            selected["worker_account"] = json!({"uid":65534,"gid":65534});
            selected
        } else {
            graph
        };
        fs::write(&config, serde_json::to_vec(&graph)?)?;
        Ok(())
    };
    let run = || session_config::run(&database, &config);
    bind(&output)?;
    let pending = session_config::review(&db, &config)?.remove(0);
    assert_eq!(pending.status, Status::Pending);
    assert_eq!(pending.files["input"], input);
    assert_eq!(pending.files["output"], output);
    assert!(run().is_err());
    let empty = decide(&db, pending, Action::Approve, vec![])?;
    assert!(empty.approved.is_empty());
    run()?;
    assert_eq!(fs::read(&output)?, b"unchanged");
    let reader = decide(&db, empty.clone(), Action::Extend, vec![read])?;
    assert!(decide(&db, empty, Action::Extend, vec![write.clone()]).is_err());
    run()?;
    assert_eq!(fs::read(&output)?, b"unchanged");
    report(
        "PASS signed_files pending launch refused, no grant and read only left output unchanged, stale write approval rejected",
    );

    let both = decide(&db, reader, Action::Extend, vec![write.clone()])?;
    assert_eq!(both.approved, actions);
    run()?;
    assert_eq!(fs::read(&input)?, challenge);
    assert_eq!(fs::read(&output)?, expected);
    assert_eq!(fs::read(&alternate)?, b"other");
    report(
        "PASS signed_files approved private read and write, 24-byte challenge reversed, input and unrelated file unchanged",
    );
    let revoked = decide(&db, both.clone(), Action::Revoke, vec![])?;
    assert!(run().is_err());
    assert!(decide(&db, both, Action::Approve, vec![write.clone()]).is_err());
    assert_eq!(fs::read(&output)?, expected);
    let writer = decide(&db, revoked, Action::Approve, vec![write.clone()])?;
    run()?;
    assert_eq!(fs::read(&output)?, b"write-only");
    assert_eq!(fs::read(&input)?, challenge);
    report(
        "PASS signed_files revoked launch refused, fresh write-only approval cannot read input or output",
    );

    bind(&alternate)?;
    let rebound = session_config::review(&db, &config)?.remove(0);
    assert_eq!(writer.artifact, rebound.artifact);
    assert_ne!(writer.scope, rebound.scope);
    assert_eq!(rebound.status, Status::Pending);
    assert_eq!(rebound.files["output"], alternate);
    assert!(run().is_err());
    assert_eq!(fs::read(&alternate)?, b"other");
    let new = decide(&db, rebound, Action::Approve, vec![write])?;
    run()?;
    assert_eq!(fs::read(&alternate)?, b"write-only");
    assert_eq!(fs::read(&output)?, b"write-only");
    assert_eq!(fs::read(&input)?, challenge);
    fixture::revoke(&db, new)?;
    fixture::revoke(&db, writer)?;
    report(
        "PASS signed_files changed output binding required fresh approval for the same signed package",
    );
    Ok(())
}

#[test]
#[ignore = "requires abi/tests/signed_storage.py workers and native OS isolation"]
fn signed_files() -> Result<(), Error> {
    fixture::run("signed-files", host)
}
