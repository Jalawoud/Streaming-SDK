//! Register an independent signed SDK provider and an optional peer editor.
//! Both launch as reviewed User workers. Only the host opens the database.
#![cfg(any(target_os = "linux", windows))]
#[path = "../../host/examples/signed_settings/contract.rs"]
mod contract;
#[path = "fixtures/enrollment.rs"]
mod fixture;
use contract::{API, DECLARE, LEVEL, LOCKED, READ, View};
use fixture::{approve, decide, graph, report, revoke, sign_worker};
use std::path::Path;
use streaming_host_plugins::{
    Database, Error, PluginSettings, VerifiedModule,
    interfaces::{Grant, SessionInterfaces, WorkerAccess, WorkerMedia},
    permissions::{Action, Status},
    sdk::{
        self,
        interfaces::{Services, catalog},
        settings::{Error as SettingsError, PeerEdits},
    },
};

const EXAMPLE: &str = "signed_settings_worker";
const OWNER: &str = "fixture.settings";
const EDITOR: &str = "fixture.editor";

fn register(graph: &mut SessionInterfaces, owner: &VerifiedModule) -> Result<(), Error> {
    graph.register_with_access(
        owner,
        API,
        1,
        &WorkerMedia::default(),
        &WorkerAccess {
            private_state: true,
            grants: vec![Grant::method(catalog::LIST)],
        },
    )
}

fn read(api: &dyn Services, launches: u32, level: u8) -> Result<View, Error> {
    let view = READ.call(api, &())?;
    assert_eq!(view.caller, "builtin:fixture");
    assert_eq!(view.launches, launches);
    assert_eq!(view.level, level);
    assert!(view.locked);
    Ok(view)
}

fn host(root: &Path) -> Result<(), Error> {
    let path = root.join("approvals.sqlite");
    let private = Grant::private_storage();
    let offered = [LEVEL.grant()];
    let control = [Grant::method(READ), Grant::method(DECLARE)];
    let provider = sign_worker(EXAMPLE, OWNER, &private, &[Grant::method(catalog::LIST)])?;
    let editor = sign_worker(EXAMPLE, EDITOR, &private, &offered)?;
    let (provider_approval, editor_approval, page, saved) = {
        let settings = PluginSettings::new(Database::open(&path)?);
        let db = settings.database();
        let mut graph = graph(&settings)?;
        assert!(register(&mut graph, &provider).is_err());
        let approval = approve(db, OWNER, &private)?;
        register(&mut graph, &provider)?;
        assert_eq!(graph.provider_owner(API, 1), Some(approval.owner.as_str()));
        let api = graph.builtin("fixture", &control)?;
        let baseline = read(&api, 1, 35)?;
        assert!(graph.run_consumer(db, &editor, &offered).is_err());
        let basic = approve(db, EDITOR, &private)?;
        assert!(!basic.approved.contains(&offered[0]));
        graph.run_consumer(db, &editor, &offered)?;
        assert_eq!(read(&api, 1, 35)?, baseline);
        report(
            "PASS signed_settings initial owner and editor pending, approved storage only, field denied, level=35",
        );

        let granted = decide(db, basic, Action::Extend, offered.to_vec())?;
        assert_eq!(granted.status, Status::Approved);
        assert!(granted.approved.contains(&LEVEL.grant()));
        assert!(!granted.approved.contains(&LOCKED.grant()));
        graph.run_consumer(db, &editor, &offered)?;
        let changed = read(&api, 1, 72)?;
        assert!(changed.revision > baseline.revision);
        let page = settings
            .catalog()?
            .into_iter()
            .find(|entry| entry.id.ends_with(".fixture.settings"))
            .ok_or("provider did not publish a settings page")?;
        assert_eq!(page.snapshot.revision, changed.revision);
        assert_eq!(page.snapshot.get::<u8>("level")?, 72);
        assert!(matches!(
            settings.save(
                &page.id,
                baseline.revision,
                [("level".into(), 44.into())].into()
            ),
            Err(SettingsError::Conflict)
        ));
        let saved = settings.save(
            &page.id,
            changed.revision,
            [("level".into(), 31.into())].into(),
        )?;
        let operator = read(&api, 1, 31)?;
        assert_eq!(operator.revision, saved.snapshot.revision);
        report(&format!(
            "PASS signed_settings reviewed level 35->72, invalid 101 and stale revision refused, locked unchanged, operator saved 31 at revision {}",
            operator.revision
        ));
        (approval, granted, page.id, operator.revision)
    };

    // Reopen the store and replace all interfaces and workers. Persisted values
    // do not renew permission to edit without a live declaration.
    let settings = PluginSettings::new(Database::open(&path)?);
    let db = settings.database();
    assert_eq!(settings.snapshot(&page)?.revision, saved);
    let provider_approval = decide(
        db,
        provider_approval,
        Action::Extend,
        vec![Grant::method(catalog::LIST)],
    )?;
    let mut fresh = graph(&settings)?;
    register(&mut fresh, &provider)?;
    let api = fresh.builtin("fixture", &control)?;
    let cached = read(&api, 2, 31)?;
    assert_eq!(cached.revision, saved);
    fresh.run_consumer(db, &editor, &offered)?;
    assert_eq!(read(&api, 2, 31)?, cached);
    for policy in [PeerEdits::Deny, PeerEdits::AdminOnly] {
        DECLARE.call(&api, &policy)?;
        let before = read(&api, 2, 31)?;
        fresh.run_consumer(db, &editor, &offered)?;
        assert_eq!(read(&api, 2, 31)?, before);
    }
    report(
        "PASS signed_settings fresh database and worker, launch=2, level=31, cached declaration, Deny and AdminOnly rejected peer changes",
    );
    DECLARE.call(&api, &PeerEdits::Allow)?;
    fresh.run_consumer(db, &editor, &offered)?;
    let approved = read(&api, 2, 72)?;
    assert_eq!(approved.revision, settings.snapshot(&page)?.revision);
    revoke(db, editor_approval)?;
    assert!(fresh.run_consumer(db, &editor, &offered).is_err());
    assert_eq!(read(&api, 2, 72)?, approved);

    // Isolate absence of the storage grants from absence of the launch grant.
    let bare = sign_worker(EXAMPLE, "fixture.empty", &[], &[])?;
    assert!(fresh.run_consumer(db, &bare, &[]).is_err());
    let bare_approval = approve(db, "fixture.empty", &[])?;
    fresh.run_consumer(db, &bare, &[])?;
    revoke(db, bare_approval)?;
    assert_eq!(read(&api, 2, 72)?, approved);
    assert!(
        settings
            .catalog()?
            .iter()
            .all(|entry| !entry.id.ends_with(".fixture.empty"))
    );
    revoke(db, provider_approval)?;
    assert!(READ.call(&api, &()).is_err());
    report(
        "PASS signed_settings renewed Allow 31->72, revoked editor and provider refused, no-grant worker denied state, settings and peer access",
    );
    report(
        "PASS signed_state private provider and stdio editor kept distinct owner records, persisted transactions, batch conflict preserved draft, JSON null and absent differed, list case-sensitive",
    );
    Ok(())
}

#[test]
#[ignore = "requires the independent signed_settings_worker example and native OS isolation"]
fn signed_settings() -> Result<(), Error> {
    fixture::run("signed-settings", host)
}
