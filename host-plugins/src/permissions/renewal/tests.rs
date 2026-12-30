use super::super::{
    Action, Decision, DeploymentPolicy, Record, Review, Status, check_selection, decide,
    decide_local, list, platform, register, write,
};
use crate::{Database, Error, VerifiedModule, package_worker, signing_message};
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use serde_json::json;
use streaming_host_sdk::privileges::{Operation, WORKER_INTERFACE, WORKER_MAJOR};

fn worker(name: &str) -> Operation {
    Operation {
        interface: WORKER_INTERFACE.into(),
        major: WORKER_MAJOR,
        operation: name.into(),
    }
}

fn signed(
    version: u8,
    level: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<VerifiedModule, Error> {
    signed_manifest(2, version, level, required, optional)
}

fn signed_manifest(
    format: u8,
    version: u8,
    level: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<VerifiedModule, Error> {
    let id = "test.update";
    let key = SigningKey::from_bytes(&[27; 32]);
    let manifest = json!({"version":format, "drivers":[], "privileges":{
        "level": level,
        "required": required.iter().copied().map(worker).collect::<Vec<_>>(),
        "optional":optional.iter().copied().map(worker).collect::<Vec<_>>()
    }});
    let image = package_worker(vec![version], &serde_json::to_vec(&manifest)?)?;
    let sig = key.sign(&signing_message(id, &image)?).to_bytes();
    VerifiedModule::verify(
        id,
        &key.verifying_key().to_public_key_pem(Default::default())?,
        image,
        &sig,
    )
}

#[test]
fn standard_private_defaults_and_explicit_reads_follow_the_installed_release() -> Result<(), Error>
{
    let db = Database::in_memory()?;
    let read = "file.read.input";
    let net = "network.tcp.reports";
    let first = signed_manifest(3, 1, "user", &[], &[])?;
    let optional = signed_manifest(3, 2, "user", &[], &[read, net, "file.read.missing"])?;
    let required = signed_manifest(3, 3, "user", &[read], &[net])?;
    let mut role = deployment();
    role.offered.retain(|op| !op.is_private_storage());
    role.files
        .insert("input".into(), "/chosen/profile.txt".into());
    write(&db, |tx| {
        tx.execute(
            "INSERT INTO worker_deployments(owner,platform,scope,available)
                    VALUES (?1,?2,'app',?3)",
            rusqlite::params![first.owner(), platform(), serde_json::to_string(&role)?],
        )?;
        Ok(())
    })?;
    let select = |next: &VerifiedModule, prior: Option<&VerifiedModule>, install| {
        check_selection(&db, next, prior.map(|m| m.artifact_digest()), install)
    };
    select(&first, None, false)?;
    assert!(list(&db)?.is_empty());
    select(&first, None, true)?;
    select(&optional, Some(&first), true)?;
    let (review, initial) = write(&db, |tx| register(tx, &optional, "app", &role, None))?;
    assert!(review.private_defaults && initial.is_some());
    assert_eq!(review.files, role.files);
    assert_eq!(review.approved, Operation::private_storage());
    assert!(select(&required, Some(&optional), true).is_err());
    let pending = list(&db)?
        .into_iter()
        .find(|r| r.status == Status::Pending)
        .unwrap();
    assert_eq!(pending.previous_grants, Some(review.approved.clone()));
    assert_eq!(pending.files, role.files);
    for invalid in [
        vec![],
        vec![worker("state")],
        vec![worker("file.read.missing")],
        vec![worker("file.write.input")],
        vec![worker(read), worker(read)],
        vec![worker(read), worker(net)],
    ] {
        let mut request = choice(&review, Action::Extend);
        request.optional = invalid;
        assert!(decide(&db, request).is_err());
    }
    let mut request = choice(&review, Action::Extend);
    request.optional.push(worker(read));
    let extended = decide(&db, request)?;
    assert!(extended.approved.contains(&worker(read)));
    assert!(!extended.approved.contains(&worker(net)));
    assert!(decide(&db, choice(&review, Action::Revoke)).is_err());
    let (_, changed) = write(&db, |tx| register(tx, &optional, "app", &role, None))?;
    assert_ne!(initial, changed);
    select(&required, Some(&optional), true)?;
    let renewed = list(&db)?
        .into_iter()
        .find(|r| r.artifact == required.artifact_digest())
        .unwrap();
    assert_eq!(renewed.approved, extended.approved);
    assert!(decide(&db, choice(&pending, Action::Approve)).is_err());
    let mut more = choice(&renewed, Action::Extend);
    more.optional.push(worker(net));
    assert!(decide(&db, more).is_err());
    decide(&db, choice(&extended, Action::Revoke))?;
    assert!(select(&required, Some(&optional), true).is_err());
    let later = signed_manifest(3, 4, "user", &[], &[])?;
    assert!(select(&later, Some(&required), true).is_err());
    Ok(())
}

#[test]
fn standard_defaults_do_not_override_legacy_choices_or_elevation() -> Result<(), Error> {
    let db = Database::in_memory()?;
    let legacy = signed(1, "user", &["state"], &["settings"])?;
    let prior = register_at(&db, &legacy, "role")?.0;
    decide(&db, choice(&prior, Action::Approve))?;
    let simple = signed_manifest(3, 2, "user", &[], &[])?;
    let pending = register_at(&db, &simple, "role")?.0;
    assert_eq!(pending.previous_grants, Some(vec![worker("state")]));
    assert_eq!(pending.status, Status::Pending);
    let denied = decide(&db, choice(&pending, Action::Deny))?;
    assert_eq!(register_at(&db, &simple, "role")?.0.status, denied.status);
    let admin = signed_manifest(3, 3, "admin", &[], &["file.read.input"])?;
    let local = register_at(&db, &admin, "fresh")?.0;
    assert_eq!(local.status, Status::Pending);
    assert!(decide(&db, choice(&local, Action::Approve)).is_err());
    let approved = decide_local(&db, choice(&local, Action::Approve))?;
    let mut request = choice(&approved, Action::Extend);
    request.optional.push(worker("file.read.input"));
    assert!(decide(&db, request).is_err());
    assert!(signed_manifest(3, 4, "root", &[], &[]).is_err());
    assert!(signed_manifest(3, 4, "user", &[], &["state"]).is_err());
    assert!(package_worker(vec![1], br#"{"version":3,"drivers":[],"privileges":null}"#).is_err());
    Ok(())
}

fn deployment() -> DeploymentPolicy {
    DeploymentPolicy {
        offered: [
            "state",
            "settings",
            "file.read.input",
            "network.tcp.reports",
        ]
        .map(worker)
        .to_vec(),
        combinations: vec![],
        files: Default::default(),
        elevated: vec![],
        scoped_user: false,
    }
}

fn register_at(db: &Database, module: &VerifiedModule, scope: &str) -> Result<Record, Error> {
    write(db, |tx| register(tx, module, scope, &deployment(), None))
}

fn choice(review: &Review, action: Action) -> Decision {
    Decision {
        owner: review.owner.clone(),
        artifact: review.artifact.clone(),
        scope: review.scope.clone(),
        revision: review.revision,
        action,
        optional: vec![],
        confirm_combinations: vec![],
    }
}

#[test]
fn fixed_updates_preserve_only_selected_options_and_revoke_the_shared_grant() -> Result<(), Error> {
    let db = Database::in_memory()?;
    let first = signed(1, "user", &["state"], &["settings"])?;
    let review = register_at(&db, &first, "one")?.0;
    let original = decide(&db, choice(&review, Action::Approve))?;
    let token = register_at(&db, &first, "one")?.1.unwrap();
    // Simulate the last unambiguous approval stored by an older host.
    write(&db, |tx| {
        tx.execute("DELETE FROM worker_consent", [])?;
        Ok(())
    })?;
    let second = signed(2, "user", &["state"], &["settings", "network.tcp.reports"])?;
    assert_eq!(register_at(&db, &second, "two")?.0.status, Status::Pending);
    let (updated, new_token) = register_at(&db, &second, "one")?;
    assert_ne!(new_token.as_ref().unwrap(), &token);
    assert_eq!(updated.approved, [worker("state")]);
    assert_eq!(register_at(&db, &second, "one")?.1, new_token);
    let third = signed(3, "user", &["state", "settings"], &[])?;
    let held = register_at(&db, &third, "one")?.0;
    assert_eq!(held.status, Status::Pending);
    assert_eq!(held.previous_grants, Some(updated.approved.clone()));
    assert!(held.approved.is_empty());
    decide(&db, choice(&held, Action::Deny))?;
    assert_eq!(register_at(&db, &third, "one")?.0.status, Status::Denied);
    let expansion = signed(5, "user", &["network.tcp.reports"], &["state"])?;
    let staged = register_at(&db, &expansion, "one")?.0;
    assert_eq!(staged.previous_grants, Some(updated.approved.clone()));
    decide(&db, choice(&updated, Action::Revoke))?;
    assert!(decide(&db, choice(&staged, Action::Approve)).is_err());
    assert!(
        register_at(&db, &expansion, "one")?
            .0
            .previous_grants
            .is_none()
    );
    assert!(decide(&db, choice(&original, Action::Revoke)).is_err());
    assert_eq!(register_at(&db, &first, "one")?.0.status, Status::Revoked);
    let fourth = signed(4, "user", &["state"], &[])?;
    assert_eq!(register_at(&db, &fourth, "one")?.0.status, Status::Pending);
    let revoked = register_at(&db, &second, "one")?.0;
    decide(&db, choice(&revoked, Action::Approve))?;
    assert_ne!(register_at(&db, &second, "one")?.1, new_token);
    assert_eq!(register_at(&db, &first, "one")?.0.status, Status::Revoked);
    assert_eq!(register_at(&db, &third, "one")?.0.status, Status::Denied);
    Ok(())
}

#[test]
fn optional_network_consent_cannot_expand_or_reappear_after_reduction() -> Result<(), Error> {
    let db = Database::in_memory()?;
    let file = "file.read.input";
    let net = "network.tcp.reports";
    let both = signed(1, "user", &[file], &[net])?;
    let mut approval = choice(&register_at(&db, &both, "role")?.0, Action::Approve);
    approval.optional.push(worker(net));
    approval
        .confirm_combinations
        .push("network-file-read".into());
    decide(&db, approval)?;
    let mandatory = signed(2, "user", &[net, file], &[])?;
    let renewed = register_at(&db, &mandatory, "role")?.0;
    assert_eq!(renewed.confirmed_combinations, ["network-file-read"]);
    let file_only = signed(3, "user", &[file], &[])?;
    let reduced = register_at(&db, &file_only, "role")?.0;
    assert_eq!(reduced.approved, [worker(file)]);
    assert!(reduced.confirmed_combinations.is_empty());
    // Even a higher version that republishes byte-for-byte identical images
    // cannot silently restore optional or required network access.
    let repeated = register_at(&db, &both, "role")?.0;
    assert_eq!(repeated.approved, [worker(file)]);
    assert!(repeated.confirmed_combinations.is_empty());
    let expanded = register_at(&db, &mandatory, "role")?.0;
    assert_eq!(expanded.status, Status::Pending);
    assert!(decide(&db, choice(&expanded, Action::Approve)).is_err());
    let mut confirmed = choice(&expanded, Action::Approve);
    confirmed
        .confirm_combinations
        .push("network-file-read".into());
    decide(&db, confirmed)?;
    Ok(())
}

#[test]
fn admin_needs_local_consent_and_root_is_never_inherited() -> Result<(), Error> {
    let db = Database::in_memory()?;
    let user = signed(1, "user", &["state"], &[])?;
    decide(
        &db,
        choice(&register_at(&db, &user, "role")?.0, Action::Approve),
    )?;
    let admin = signed(2, "admin", &["state"], &[])?;
    let pending = register_at(&db, &admin, "role")?.0;
    assert_eq!(pending.status, Status::Pending);
    assert!(decide(&db, choice(&pending, Action::Approve)).is_err());
    decide_local(&db, choice(&pending, Action::Approve))?;
    let next = signed(3, "admin", &["state"], &[])?;
    assert_eq!(register_at(&db, &next, "role")?.0.status, Status::Approved);
    let root = signed(4, "root", &[], &[])?;
    assert_eq!(
        register_at(&db, &root, "role")?.0.status,
        Status::Unsupported
    );
    let down = signed(5, "user", &["state"], &[])?;
    assert_eq!(register_at(&db, &down, "role")?.0.status, Status::Approved);
    let up = signed(6, "admin", &["state"], &[])?;
    assert_eq!(register_at(&db, &up, "role")?.0.status, Status::Pending);
    Ok(())
}

#[test]
fn managed_update_is_atomic_across_deployments_and_checks_revocation_at_install()
-> Result<(), Error> {
    let db = Database::in_memory()?;
    let first = signed(1, "user", &["state"], &["settings"])?;
    let updated = signed(2, "user", &["settings"], &[])?;
    let select = |install| check_selection(&db, &updated, Some(first.artifact_digest()), install);
    for role in ["one", "two"] {
        write(&db, |tx| {
            tx.execute(
                "INSERT INTO worker_deployments(owner,platform,scope,available)
                VALUES (?1,?2,?3,?4)",
                rusqlite::params![
                    first.owner(),
                    platform(),
                    role,
                    serde_json::to_string(&deployment())?
                ],
            )?;
            Ok(())
        })?;
        let mut proposal = choice(&register_at(&db, &first, role)?.0, Action::Approve);
        if role == "one" {
            proposal.optional.push(worker("settings"));
        }
        decide(&db, proposal)?;
    }
    assert!(select(true).is_err());
    let reviews = list(&db)?;
    assert_eq!(reviews.len(), 3);
    let held = reviews
        .iter()
        .find(|r| r.status == Status::Pending)
        .unwrap();
    assert_eq!(held.scope, "two");
    decide(&db, choice(held, Action::Approve))?;
    select(false)?;
    assert_eq!(list(&db)?.len(), 3);
    let original = reviews.iter().find(|r| r.scope == "one").unwrap();
    let revoked = decide(&db, choice(original, Action::Revoke))?;
    assert!(select(true).is_err());
    let mut grant = choice(&revoked, Action::Approve);
    grant.optional.push(worker("settings"));
    let approved = decide(&db, grant)?;
    select(true)?;
    let approvals = list(&db)?;
    assert_eq!(approvals.len(), 4);
    assert!(approvals.iter().all(|r| r.status == Status::Approved));
    decide(&db, choice(&approved, Action::Revoke))?;
    assert!(select(true).is_err());
    assert!(
        list(&db)?
            .iter()
            .filter(|r| r.scope == "two")
            .all(|r| r.status == Status::Approved)
    );
    Ok(())
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn scoped_graph_migrates_only_after_an_exact_match_and_preserves_revocation() -> Result<(), Error> {
    use crate::{interfaces::WorkerAccount, permissions::Deployment, session_config::GraphScope};
    let db = Database::in_memory()?;
    let mut module = signed(1, "user", &["state"], &[])?;
    let preview = |module: &VerifiedModule| -> Result<Review, Error> {
        Ok(
            Deployment::standalone(WorkerAccount::select(WorkerAccount::for_test())?, false)
                .preview(module, &db)?
                .unwrap(),
        )
    };
    module.graph = Some(GraphScope {
        digest: "original".into(),
        legacy: None,
    });
    let pending = preview(&module)?;
    let approved = decide(&db, choice(&pending, Action::Approve))?;
    let scoped = |digest: &str, raw: &str| {
        Some(GraphScope {
            digest: digest.into(),
            legacy: Some(raw.into()),
        })
    };
    module.graph = scoped("component", "original");
    assert_eq!(preview(&module)?.scope, approved.scope);
    module.graph = scoped("component", "reformatted");
    assert_eq!(preview(&module)?.status, Status::Approved);
    assert_eq!(list(&db)?.len(), 1);
    decide(&db, choice(&approved, Action::Revoke))?;
    assert_eq!(preview(&module)?.status, Status::Revoked);
    module.graph = scoped("different route", "new listener");
    assert_eq!(preview(&module)?.status, Status::Pending);
    Ok(())
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn a_managed_fallback_cannot_issue_a_new_grant() -> Result<(), Error> {
    use crate::module::UpdateMode;
    let db = Database::in_memory()?;
    let selected = signed(1, "user", &["state"], &[])?;
    decide(
        &db,
        choice(&register_at(&db, &selected, "role")?.0, Action::Approve),
    )?;
    let fallback = signed(2, "user", &["state"], &[])?.track_updates(UpdateMode::RequireExact);
    assert_eq!(
        register_at(&db, &fallback, "role")?.0.status,
        Status::Pending
    );
    Ok(())
}

#[test]
fn unordered_legacy_history_cannot_restore_more_than_the_installed_version() -> Result<(), Error> {
    let db = Database::in_memory()?;
    let broad = signed(1, "user", &["state", "settings"], &[])?;
    let current = signed(2, "user", &["state"], &[])?;
    let request = register_at(&db, &broad, "role")?.0;
    decide(&db, choice(&request, Action::Approve))?;
    assert_eq!(
        register_at(&db, &current, "role")?.0.status,
        Status::Approved
    );
    write(&db, |tx| {
        tx.execute("DELETE FROM worker_consent", [])?;
        tx.execute(
            "INSERT INTO worker_deployments(owner,platform,scope,available)
                    VALUES (?1,?2,'role',?3)",
            rusqlite::params![
                current.owner(),
                platform(),
                serde_json::to_string(&deployment())?
            ],
        )?;
        Ok(())
    })?;
    let compatible = signed(3, "user", &["state"], &[])?;
    // The manual path cannot guess between two unordered decisions.
    assert_eq!(
        register_at(&db, &compatible, "role")?.0.status,
        Status::Pending
    );
    let installed = Some(current.artifact_digest());
    assert!(check_selection(&db, &broad, installed, true).is_err());
    check_selection(&db, &compatible, installed, true)?;
    let reviews = list(&db)?;
    assert_eq!(
        reviews
            .iter()
            .find(|r| r.artifact == broad.artifact_digest())
            .unwrap()
            .status,
        Status::Pending
    );
    assert_eq!(
        reviews
            .iter()
            .find(|r| r.artifact == compatible.artifact_digest())
            .unwrap()
            .approved,
        [worker("state")]
    );
    Ok(())
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn automatic_playback_excludes_optional_storage_and_device_roles() -> Result<(), Error> {
    use crate::{
        interfaces::{ProcessingScope, WorkerAccount},
        permissions::Deployment,
    };
    let account = WorkerAccount::select(WorkerAccount::for_test())?;
    let db = Database::in_memory()?;
    let channels = vec!["audio_plan", "frame_plan"];
    let combined = signed(9, "user", &channels, &[])?;
    let role = Deployment::new("local plans", account).plans(channels, &ProcessingScope::default());
    assert!(role.preview(&combined, &db)?.unwrap().automatic);
    for name in [
        "audio_plan",
        "frame_plan",
        "capture_observe",
        "encoder_observe",
    ] {
        let module = signed(1, "user", &[name], &[])?;
        let role = || {
            Deployment::new("signed local plan", account)
                .channel("settings", true)
                .plans(vec![name], &ProcessingScope::default())
        };
        let r = role().preview(&module, &db)?.unwrap();
        assert_eq!(r.status, Status::Approved, "{name}");
        assert!(r.automatic);
        assert_eq!(r.approved, vec![worker(name)]);
        decide(&db, choice(&r, Action::Revoke))?;
        assert_eq!(
            role().preview(&module, &db)?.unwrap().status,
            Status::Revoked
        );
        assert!(role().authorize(&module, Some(&db)).is_err());
    }
    for (name, optional) in [
        ("input_plan", vec![]),
        ("launch_plan", vec![]),
        ("gamepad_plan", vec![]),
        ("audio_plan", vec!["state"]),
        ("frame_plan", vec!["network"]),
        ("frame_plan", vec!["settings"]),
        ("frame_plan", vec!["gpu"]),
    ] {
        let module = signed(2, "user", &[name], &optional)?;
        let r = Deployment::new("other plan", account)
            .plans(vec![name], &ProcessingScope::default())
            .preview(&module, &db)?
            .unwrap();
        assert!(!r.automatic);
        assert_ne!(r.status, Status::Approved);
    }
    use crate::interfaces::WorkerMedia;
    let plan = signed(5, "user", &["frame_plan"], &[])?;
    for (role, media) in [
        (
            "peer",
            WorkerMedia {
                peers: vec![crate::interfaces::PeerGrant {
                    transport: streaming_host_sdk::privileges::NetworkTransport::Tcp,
                    name: "reports".into(),
                    peer: "127.0.0.1:9000".parse()?,
                }],
                ..Default::default()
            },
        ),
        (
            "device",
            WorkerMedia {
                gpu: Some("/dev/dri/renderD128".into()),
                ..Default::default()
            },
        ),
    ] {
        let review = Deployment::new(role, account)
            .media(&media)
            .plans(vec!["frame_plan"], &ProcessingScope::default())
            .preview(&plan, &db);
        #[cfg(windows)]
        if role == "device" {
            assert_eq!(
                review
                    .err()
                    .expect("Windows must reject DRM device grants")
                    .to_string(),
                "Windows isolated workers do not support media device grants"
            );
            continue;
        }
        let review = review?.unwrap();
        assert!(!review.automatic);
        assert_ne!(review.status, Status::Approved);
    }
    let p = signed(3, "user", &["process"], &[])?;
    let generic = Deployment::new("CPU processor v1", account).requiring_user("process");
    assert_eq!(generic.preview(&p, &db)?.unwrap().status, Status::Pending);
    // Privileged manifests cannot request a User-only channel, even for review.
    for level in ["admin", "root"] {
        assert!(signed(4, level, &["frame_plan"], &[]).is_err());
    }
    Ok(())
}

#[test]
#[cfg(any(target_os = "linux", windows))]
fn playback_consent_survives_restarts_and_respects_revocation() -> Result<(), Error> {
    use crate::interfaces::{
        WorkerAccount,
        cpu_processor::{Access, Config, Source},
    };
    use streaming_host_sdk::cpu_processor::Format;
    let module = signed(1, "user", &["process"], &[])?;
    let db = Database::in_memory()?;
    let mut config = Config {
        application: "example".into(),
        resource: "preview".into(),
        source: Source::Synthetic,
        app_id: 24,
        session_id: 412,
        generation: 1,
        format: Format {
            width: 320,
            height: 180,
        },
        account: WorkerAccount::for_test(),
    };
    let first = config.review_for(Access::Read, &module, &db)?;
    for i in 2..=1030 {
        config.session_id += 1;
        config.generation = i;
        let row = config.review_for(Access::Read, &module, &db)?;
        assert_eq!(row.status, Status::Approved);
    }
    assert_eq!(list(&db)?.len(), 1);
    decide(&db, choice(&first, Action::Revoke))?;
    config.generation += 1;
    assert_eq!(
        config.review_for(Access::Read, &module, &db)?.status,
        Status::Revoked
    );
    let update = signed(2, "user", &["process"], &[])?;
    assert_ne!(
        config.review_for(Access::Read, &update, &db)?.status,
        Status::Approved
    );
    Ok(())
}

#[test]
fn local_additions_renew_but_external_and_elevated_changes_wait() -> Result<(), Error> {
    let db = Database::in_memory()?;
    let old = signed(1, "user", &["state"], &[])?;
    let prior = register_at(&db, &old, "local")?.0;
    decide(&db, choice(&prior, Action::Approve))?;
    let safe = signed(2, "user", &["state", "settings"], &[])?;
    assert_eq!(register_at(&db, &safe, "local")?.0.status, Status::Approved);
    for (index, op) in ["network.tcp.reports", "file.read.input"]
        .iter()
        .enumerate()
    {
        let risk = signed(3 + index as u8, "user", &["state", op], &[])?;
        assert_eq!(register_at(&db, &risk, "local")?.0.status, Status::Pending);
    }
    let admin = signed(5, "admin", &["state"], &[])?;
    assert_eq!(register_at(&db, &admin, "local")?.0.status, Status::Pending);
    Ok(())
}

#[test]
fn independent_reviews_do_not_expire_or_fill_a_global_quota() -> Result<(), Error> {
    let db = Database::in_memory()?;
    let module = signed(1, "user", &["state"], &[])?;
    let first = register_at(&db, &module, "initial")?.0;
    decide(&db, choice(&first, Action::Approve))?;
    write(&db, |tx| {
        for n in 0..1024 {
            register(tx, &module, &format!("app-{n}"), &deployment(), None)?;
        }
        Ok(())
    })?;
    assert_eq!(list(&db)?.len(), 1025);
    assert_eq!(
        register_at(&db, &module, "initial")?.0.status,
        Status::Approved
    );
    Ok(())
}

#[test]
fn managed_local_update_continues_until_new_outbound_access() -> Result<(), Error> {
    let db = Database::in_memory()?;
    let first = signed(1, "user", &["state"], &[])?;
    write(&db, |tx| {
        tx.execute(
            "INSERT INTO worker_deployments(owner,platform,scope,available) VALUES (?1,?2,'app',?3)",
            rusqlite::params![first.owner(), platform(), serde_json::to_string(&deployment())?],
        )?;
        Ok(())
    })?;
    decide(
        &db,
        choice(&register_at(&db, &first, "app")?.0, Action::Approve),
    )?;
    let local = signed(2, "user", &["state", "settings"], &[])?;
    check_selection(&db, &local, Some(first.artifact_digest()), true)?;
    let external = signed(3, "user", &["state", "network.tcp.reports"], &[])?;
    let install = || check_selection(&db, &external, Some(local.artifact_digest()), true);
    assert!(install().is_err());
    let pending = list(&db)?
        .into_iter()
        .find(|r| r.status == Status::Pending)
        .unwrap();
    decide(&db, choice(&pending, Action::Approve))?;
    install()?;
    Ok(())
}
