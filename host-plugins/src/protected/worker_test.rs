//! Isolated Admin worker using the real signed launch, live approvals, stdio
//! state broker and Vault implementation. Provision two disposable namespaces
//! in memory so this test never connects to a machine credential service.
#[path = "../../tests/fixtures/enrollment.rs"]
mod fixture;
use super::{Database, Error, ProtectedStateStore, Vault};
use crate::{
    interfaces::{Grant, WorkerAccount},
    module::backend,
    permissions::{self, Action, Decision, Deployment, Status},
    sdk::privileges::Level,
};
use std::path::Path;

fn host(root: &Path) -> Result<(), Error> {
    let db = Database::open(&root.join("approvals.sqlite"))?;
    let grants = [Grant {
        interface: "streaming.worker".into(),
        major: 1,
        operation: "protected".into(),
    }];
    let module = fixture::sign_worker_at_level(
        "signed_channels_worker",
        "fixture.protected",
        &grants,
        &[],
        Level::Admin,
    )?;
    let account = WorkerAccount::select(rustix::process::geteuid().is_root().then_some(
        WorkerAccount {
            uid: 65534,
            gid: 65534,
        },
    ))?;
    let deployment = || Deployment::standalone(account, true);
    let pending = deployment()
        .preview(&module, &db)?
        .ok_or("missing signed worker review")?;
    assert_eq!(pending.status, Status::Pending);
    let owner = pending.owner.clone();
    let decision = || Decision {
        owner: owner.clone(),
        artifact: pending.artifact.clone(),
        scope: pending.scope.clone(),
        revision: pending.revision,
        action: Action::Approve,
        optional: vec![],
        confirm_combinations: vec![],
    };
    const KEY: &str = "fixture/synthetic";
    let backing = Database::in_memory()?;
    let vault = Vault(backing.scoped(owner.clone()));
    let other = Vault(backing.scoped("fixture.other".into()));
    vault.compare_exchange_secret(KEY, None, Some(&[0, 255]))?;
    other.compare_exchange_secret(KEY, None, Some(&[5]))?;
    let run = || -> Result<(), Error> {
        let activation = deployment()
            .authorize(&module, Some(&db))?
            .ok_or("missing approval")?;
        backend::run(
            &module,
            &db,
            Some(&vault),
            None,
            account,
            backend::Resources::default(),
            Some(activation),
        )
    };
    assert!(run().is_err());
    assert!(permissions::decide(&db, decision()).is_err());
    let granted = permissions::decide_local(&db, decision())?;
    assert_eq!(granted.status, Status::Approved);
    assert_eq!(granted.approved, &grants);
    run()?;
    assert_eq!(vault.get_secret(KEY)?, Some(vec![3, 4]));
    assert_eq!(other.get_secret(KEY)?, Some(vec![5]));
    let ordinary_count: i64 = db.read_builtin(|tx| {
        Ok(tx.query_row(
            "SELECT count(*) FROM module_records WHERE owner=?1 AND key=?2",
            (&owner, KEY),
            |row| row.get(0),
        )?)
    })?;
    assert_eq!(ordinary_count, 0);
    fixture::revoke(&db, granted)?;
    assert!(run().is_err());
    assert_eq!(vault.get_secret(KEY)?, Some(vec![3, 4]));
    fixture::report(
        "PASS signed_protected Linux isolated Admin worker, console denied and local approval required, protected read and two compare-exchanges through SDK and ABI broker callbacks, stale update refused, second owner unchanged, no ordinary copy, revocation enforced",
    );
    Ok(())
}

#[test]
#[ignore = "requires the signed_channels.py worker and native Linux isolation"]
fn signed_protected() -> Result<(), Error> {
    fixture::run("signed-protected", host)
}
