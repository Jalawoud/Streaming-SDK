use super::*;
use crate::Filter;
use openssl::{
    pkey::{PKey, Private},
    sign::Signer,
};
use serde_json::{Value, json};

const CLIENT: &str = "1.0.0";
const LIFT: &str = "tsuki.shadow-lift";
const EVENING: &str = "tsuki.evening";
const TEST_REPO: &str = "https://publisher.test/";

fn enabled_library() -> State {
    let mut s = State::default();
    s.repositories
        .insert(OFFICIAL.into(), repository::official().unwrap());
    s.install(OFFICIAL, LIFT, false).unwrap();
    s.enable(LIFT, true).unwrap();
    s
}
#[test]
fn previous_collection_keeps_verified_receipts_only() {
    let mut old = enabled_library();
    old.repositories.remove(OFFICIAL);
    old.installed.get_mut(LIFT).unwrap().repo = "tsuki:collection".into();
    for receipt in old.receipts.values_mut() {
        receipt.source.address = "tsuki:collection".into();
    }
    let mut state = hydrate(old, CLIENT).unwrap();
    assert!(state.installed[LIFT].enabled);
    assert_eq!(state.installed[LIFT].repo, OFFICIAL);
    state.verify_installed(LIFT).unwrap();
    state.installed.get_mut(LIFT).unwrap().bytes.clear();
    assert!(state.verify_installed(LIFT).is_err());
}

fn strength(value: Value) -> Config {
    Config::from([("strength".into(), value)])
}
fn assert_problem<T>(r: Result<T>, problem: Problem) {
    assert_eq!(
        r.err()
            .expect("expected rejection")
            .downcast_ref::<Problem>(),
        Some(&problem)
    );
}
fn sample(s: Selected) -> Vec<u8> {
    let Some(Filter::Signed(id, lut)) = s.filter else {
        panic!("missing verified operation");
    };
    assert_eq!(id, LIFT);
    let mut v: Vec<_> = (0..=255).collect();
    lut.map_luma(&mut v, false);
    v
}

#[test]
fn collection_install_enable_configure_restart_and_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let fresh = read_at(root, CLIENT).unwrap();
    assert_eq!(
        fs::read_dir(root).unwrap().count(),
        0,
        "a reader must not create library files"
    );
    assert!(fresh.selected(false).unwrap().filter.is_none());
    change_at(root, CLIENT, |s| {
        s.install(OFFICIAL, LIFT, false)?;
        s.install(OFFICIAL, EVENING, false)?;
        assert!(!s.installed[LIFT].enabled && !s.installed[EVENING].enabled);
        assert_eq!(s.receipts.len(), 1); // one shared signed snapshot
        s.enable(LIFT, true)?;
        s.enable(EVENING, true)?;
        s.enable(EVENING, false)?;
        assert_problem(s.install(OFFICIAL, LIFT, true), Problem::NoUpdate);
        Ok(())
    })
    .unwrap();
    // A session owns its verified operation, not a live reference into the library.
    let first_session = read_at(root, CLIENT).unwrap().selected(false).unwrap();
    change_at(root, CLIENT, |s| s.configure(LIFT, strength(json!(0)))).unwrap();
    assert_problem(
        change_at(root, CLIENT, |s| s.configure(LIFT, strength(json!(101)))),
        Problem::BadConfig,
    );
    let identity: Vec<_> = (0..=255).collect();
    assert_eq!(
        sample(read_at(root, CLIENT).unwrap().selected(false).unwrap()),
        identity
    );
    assert_ne!(sample(first_session), identity);
    change_at(root, CLIENT, |s| {
        s.enable(LIFT, false)?;
        s.enable(EVENING, true)?;
        assert_eq!(s.installed[LIFT].config, strength(json!(0)));
        s.uninstall(LIFT)?;
        s.uninstall(EVENING)
    })
    .unwrap();
    let s = read_at(root, CLIENT).unwrap();
    assert!(s.installed.is_empty() && s.receipts.is_empty());
}

#[test]
fn unsigned_edits_cannot_pass_enable_or_session_verification() {
    // Valid individual fields are insufficient: the whole declaration must match
    // an authenticated receipt from the installed source, not a mutable summary.
    for field in [
        "description",
        "version",
        "contract",
        "key",
        "bytes",
        "digest",
        "signature",
        "receipt",
        "dependencies",
        "signature_claim",
        "config",
    ] {
        let mut s = enabled_library();
        let p = s.installed.get_mut(LIFT).unwrap();
        match field {
            "description" => p.manifest.description = "Different".into(),
            "version" => p.manifest.version = "9.0.0".into(),
            "contract" => p.manifest.contract = super::super::PAD_CONTRACT.into(),
            "key" => p.key = "00".repeat(32),
            "bytes" => p.bytes.replace_range(..2, "00"),
            "digest" => p.manifest.sha256 = "11".repeat(32),
            "signature" => p.signature = "ff".repeat(64),
            "receipt" => p.receipt = "22".repeat(32),
            "dependencies" => {
                p.manifest.links.dependencies =
                    crate::plugins::dependencies::Required::Legacy(vec![EVENING.into()])
            }
            "config" => p.config = strength(json!("90")),
            // Roundtrip as a disk editor would: cached verification is never accepted
            // from a save file. Do NOT mutate an already memoized receipt in memory.
            "signature_claim" => {
                let key = p.receipt.clone();
                let mut raw = serde_json::to_value(&s).unwrap();
                raw["receipts"][key]["source"]["signature"] = json!("ff".repeat(64));
                s = serde_json::from_value(raw).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(s.selected(true).is_err(), "stream accepted {field}");
        s.enable(LIFT, false).unwrap();
        assert!(s.selected(false).unwrap().filter.is_none());
        assert!(s.enable(LIFT, true).is_err(), "enable accepted {field}");
        assert!(!s.installed[LIFT].enabled);
    }
}

fn sign(k: &PKey<Private>, bytes: &[u8]) -> Vec<u8> {
    Signer::new_without_digest(k)
        .unwrap()
        .sign_oneshot_to_vec(bytes)
        .unwrap()
}
// Independently sign the catalog and artifacts. Exercise the *disk* representation
// of provenance without a real network, and without bypassing any signature checks.
fn signed_repo(
    key: &PKey<Private>,
    from: Option<&PKey<Private>>,
    serial: u64,
    manifests: Vec<Manifest>,
) -> Source {
    let mut catalog = repository::official().unwrap().catalog;
    catalog.plugins = manifests;
    catalog.serial = serial;
    let raw = key.raw_public_key().unwrap();
    let (initial, rotations) = match from {
        None => (raw.clone(), json!([])),
        Some(old) => {
            let transition = [
                b"tsuki-repository-key-rotation/v1\0".as_slice(),
                raw.as_slice(),
            ]
            .concat();
            (
                old.raw_public_key().unwrap(),
                json!([{ "key":hex::encode(&raw), "signature":hex::encode(sign(old,&transition)) }]),
            )
        }
    };
    let signed = serde_json::to_string(&catalog).unwrap();
    let source: Source = serde_json::from_value(json!({
        "address": TEST_REPO, "key": hex::encode(&raw), "initial_key": hex::encode(initial),
        "rotations": rotations, "fingerprint": hex::encode(sha256(&raw)),
        "catalog": catalog, "signed_catalog": signed, "signature": hex::encode(sign(key,signed.as_bytes()))
    })).unwrap();
    source.validate().unwrap();
    source
}
fn artifact() -> (Manifest, Vec<u8>) {
    let src = repository::official().unwrap();
    let m = src
        .catalog
        .plugins
        .iter()
        .find(|p| p.id == LIFT)
        .unwrap()
        .clone();
    let (bytes, _) = repository::artifact(&src, &m).unwrap();
    (m, bytes)
}

#[test]
fn signed_face_map_survives_enable_update_and_restart() {
    let key = PKey::generate_ed25519().unwrap();
    let id = "example.pad";
    let mut m = artifact().0;
    m.id = id.into();
    m.contract = super::super::PAD_CONTRACT.into();
    m.platforms = vec![std::env::consts::OS.into()];
    m.settings.clear();
    let dir = tempfile::tempdir().unwrap();
    for (serial, buttons) in [(1, [1, 0, 3, 2]), (2, [3, 1, 0, 2])] {
        let mut bytes = format!("streaming-module/1\n{}\n{id}\n", m.contract).into_bytes();
        bytes.extend(buttons);
        m.sha256 = hex::encode(sha256(&bytes));
        m.version = format!("1.0.{serial}");
        change_at(dir.path(), CLIENT, |s| {
            s.repositories.insert(
                TEST_REPO.into(),
                signed_repo(&key, None, serial, vec![m.clone()]),
            );
            s.install_with(TEST_REPO, id, serial > 1, |_, _, _| {
                Ok((bytes.clone(), sign(&key, &bytes)))
            })?;
            if serial == 1 {
                s.enable(id, true)?;
            }
            Ok(())
        })
        .unwrap();
        let state = read_at(dir.path(), CLIENT).unwrap();
        let (selected, report) = Selected::default()
            .with_state(&state, super::super::stream_supports_face_maps())
            .unwrap();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].id, id);
        let map = selected.pad.unwrap().1;
        assert_eq!(map, super::super::FaceMap::parse(&buttons).unwrap());
        // Use the installed operation after each reopen. Preserve non-face
        // inputs (including extended bits) through either signed revision.
        let other = 0x8431_0a05;
        for (source, target) in buttons.into_iter().enumerate() {
            assert_eq!(
                map.apply(other | (1 << (12 + source))),
                other | (1 << (12 + target))
            );
        }
        assert_problem(state.selected(false), Problem::Incompatible);
    }
}

#[test]
fn compatibility_uses_the_current_manager_after_restart() {
    let data = tempfile::tempdir().unwrap();
    let bundle = tempfile::tempdir().unwrap();
    let app = |version| {
        Manager::new(
            "org.example.viewer",
            version,
            crate::Paths {
                private_data: Some(data.path().to_owned()),
                bundled_plugins: Some(bundle.path().to_owned()),
            },
        )
        .unwrap()
    };
    let current = app("2.0.0");
    let earlier = app("2.0.0-beta.1");
    let (mut manifest, bytes) = artifact();
    manifest.min_version = "2.0.0".into();
    let key = PKey::generate_ed25519().unwrap();
    change(&current, |state| {
        state
            .repositories
            .insert(TEST_REPO.into(), signed_repo(&key, None, 1, vec![manifest]));
        state.install_with(TEST_REPO, LIFT, false, |_, _, _| {
            Ok((bytes.clone(), sign(&key, &bytes)))
        })?;
        state.enable(LIFT, true)
    })
    .unwrap();

    let old = read(&earlier).unwrap();
    assert_problem(old.selected(false), Problem::Incompatible);
    let issue = old.issue_detail(&old.installed[LIFT].manifest).unwrap();
    assert_eq!(issue.code, "client_version");
    assert!(issue.message.contains("2.0.0-beta.1"));
    assert_problem(
        change(&earlier, |state| state.configure(LIFT, strength(json!(25)))),
        Problem::Incompatible,
    );
    let fresh = read(&current).unwrap();
    assert!(fresh.selected(false).unwrap().filter.is_some());
    assert!(fresh.installed[LIFT].config.is_empty());
    assert!(
        serde_json::to_value(&fresh)
            .unwrap()
            .get("client_version")
            .is_none()
    );
}

#[test]
fn rotation_and_catalog_pruning_do_not_invalidate_old_installations() {
    let (m, bytes) = artifact();
    let old = PKey::generate_ed25519().unwrap();
    let new = PKey::generate_ed25519().unwrap();
    let dir = tempfile::tempdir().unwrap();
    change_at(dir.path(), CLIENT, |s| {
        s.repositories.insert(
            TEST_REPO.into(),
            signed_repo(&old, None, 1, vec![m.clone()]),
        );
        s.install_with(TEST_REPO, LIFT, false, |_, _, _| {
            Ok((bytes.clone(), sign(&old, &bytes)))
        })?;
        s.configure(LIFT, strength(json!(37)))?;
        s.enable(LIFT, true)?;
        // The next signed catalog rotates the key AND no longer lists this revision.
        s.repositories
            .insert(TEST_REPO.into(), signed_repo(&new, Some(&old), 2, vec![]));
        Ok(())
    })
    .unwrap();
    let mut s = read_at(dir.path(), CLIENT).unwrap();
    assert!(s.selected(false).is_ok());
    assert_problem(s.install(OFFICIAL, LIFT, false), Problem::SourceConflict);
    // A different publisher with its own perfectly valid signature is not in our lineage.
    s.repositories.insert(
        TEST_REPO.into(),
        signed_repo(&new, None, 3, vec![m.clone()]),
    );
    assert_problem(s.verify_installed(LIFT), Problem::DamagedPackage);

    let mut next = m.clone();
    next.version = "1.1.0".into();
    // A new signed revision cannot silently discard existing overrides or switch
    // off a working filter to hide a missing dependency.
    for problem in [
        Problem::BadConfig,
        Problem::Dependency,
        Problem::BadSignature,
    ] {
        let mut broken = next.clone();
        match problem {
            Problem::BadConfig => broken.settings.clear(),
            Problem::Dependency => {
                broken.links.dependencies =
                    crate::plugins::dependencies::Required::Legacy(vec!["other.required".into()])
            }
            _ => (),
        }
        s.repositories.insert(
            TEST_REPO.into(),
            signed_repo(&new, Some(&old), 3, vec![broken]),
        );
        assert_problem(
            s.install_with(TEST_REPO, LIFT, true, |_, _, _| {
                Ok((
                    bytes.clone(),
                    sign(
                        if problem == Problem::BadSignature {
                            &old
                        } else {
                            &new
                        },
                        &bytes,
                    ),
                ))
            }),
            problem,
        );
        assert_eq!(s.installed[LIFT].manifest.version, m.version);
        assert!(s.selected(false).is_ok() && s.installed[LIFT].enabled);
    }
    s.repositories.insert(
        TEST_REPO.into(),
        signed_repo(&new, Some(&old), 4, vec![next]),
    );
    s.install_with(TEST_REPO, LIFT, true, |_, _, _| {
        Ok((bytes.clone(), sign(&new, &bytes)))
    })
    .unwrap();
    assert_eq!(
        s.installed[LIFT].key,
        hex::encode(new.raw_public_key().unwrap())
    );
    assert_eq!(s.installed[LIFT].config, strength(json!(37)));
    assert!(s.installed[LIFT].enabled && s.selected(false).is_ok());
    assert_eq!(s.receipts.len(), 1);
}

#[test]
fn authenticated_artifact_and_signed_catalog_must_agree_on_identity_and_contract() {
    let k = PKey::generate_ed25519().unwrap();
    let (m, bytes) = artifact();
    for swapped_id in [true, false] {
        let mut advertised = m.clone();
        let payload = if swapped_id {
            advertised.id = "other.module".into();
            bytes.clone()
        } else {
            let mut b = format!("streaming-module/1\ncontroller/face-map/1\n{LIFT}\n").into_bytes();
            b.extend([1, 0, 2, 3]);
            b
        };
        advertised.sha256 = hex::encode(sha256(&payload));
        let id = advertised.id.clone();
        let mut s = State::default();
        s.repositories
            .insert(TEST_REPO.into(), signed_repo(&k, None, 1, vec![advertised]));
        assert_problem(
            s.install_with(TEST_REPO, &id, false, |_, _, _| {
                Ok((payload.clone(), sign(&k, &payload)))
            }),
            Problem::InvalidPackage,
        );
        assert!(s.installed.is_empty() && s.receipts.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn a_descriptor_inherited_by_a_child_does_not_keep_the_writer_busy() {
    let dir = tempfile::tempdir().unwrap();
    let lock = writer(dir.path()).unwrap();
    // A helper starting on another thread inherits the file description until exec.
    let inherited = lock.0.try_clone().unwrap();
    assert_problem(writer(dir.path()), Problem::Busy);
    drop(lock);
    let _next = writer(dir.path()).unwrap();
    drop(inherited);
}

#[test]
fn writer_contention_does_not_block_snapshot_or_publish_partial_work() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    change_at(root, CLIENT, |s| s.install(OFFICIAL, LIFT, false)).unwrap();
    let before = fs::read(root.join(STATE_FILE)).unwrap();
    assert_problem(
        change_at::<()>(root, CLIENT, |s| {
            s.enable(LIFT, true)?;
            assert!(!read_at(root, CLIENT)?.installed[LIFT].enabled);
            assert_problem(change_at(root, CLIENT, |_| Ok(())), Problem::Busy);
            Err(Problem::Conflict.into())
        }),
        Problem::Conflict,
    );
    assert_eq!(fs::read(root.join(STATE_FILE)).unwrap(), before);
    assert_problem(
        change_at(root, CLIENT, |s| {
            s.installed.get_mut(LIFT).unwrap().bytes = "0".repeat(MAX_STATE);
            Ok(())
        }),
        Problem::Limit,
    );
    assert_eq!(fs::read(root.join(STATE_FILE)).unwrap(), before);
    assert_eq!(fs::read_dir(root).unwrap().count(), 2); // stable lock and state, no visible staging
    fs::write(root.join(STATE_FILE), vec![b' '; MAX_STATE + 1]).unwrap();
    assert_problem(read_at(root, CLIENT), Problem::Limit);
    fs::write(root.join(STATE_FILE), b"{truncated").unwrap();
    assert_problem(change_at(root, CLIENT, |_| Ok(())), Problem::CorruptState);
    assert_eq!(fs::read(root.join(STATE_FILE)).unwrap(), b"{truncated");
}

#[test]
fn unexpected_directory_is_not_opened_as_a_library_file() {
    for name in [LOCK_FILE, STATE_FILE] {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(name)).unwrap();
        assert_problem(change_at(dir.path(), CLIENT, |_| Ok(())), Problem::Storage);
        assert!(dir.path().join(name).is_dir());
    }
}

#[cfg(unix)]
#[test]
fn links_and_special_files_cannot_redirect_library_access() {
    use std::os::unix::fs::symlink;
    use std::process::Command;
    for name in [LOCK_FILE, STATE_FILE] {
        for kind in ["symlink", "dangling", "hardlink", "fifo"] {
            let dir = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            let victim = outside.path().join("other");
            let file = dir.path().join(name);
            if kind != "dangling" {
                fs::write(&victim, b"unrelated").unwrap();
            }
            match kind {
                "symlink" | "dangling" => symlink(&victim, &file).unwrap(),
                "hardlink" => fs::hard_link(&victim, &file).unwrap(),
                _ => assert!(Command::new("mkfifo").arg(file).status().unwrap().success()),
            }
            assert_problem(change_at(dir.path(), CLIENT, |_| Ok(())), Problem::Storage);
            if kind == "dangling" {
                assert!(!victim.exists());
            } else {
                assert_eq!(fs::read(victim).unwrap(), b"unrelated");
            }
        }
    }
}

#[test]
fn admission_receipt_is_not_a_license_to_roll_back_or_fork_catalogs() {
    let (m, bytes) = artifact();
    let k = PKey::generate_ed25519().unwrap();
    let mut s = State::default();
    s.repositories
        .insert(TEST_REPO.into(), signed_repo(&k, None, 9, vec![m.clone()]));
    s.install_with(TEST_REPO, LIFT, false, |_, _, _| {
        Ok((bytes.clone(), sign(&k, &bytes)))
    })
    .unwrap();
    s.enable(LIFT, true).unwrap();
    // These are individually valid signed receipts. Same signer is not enough.
    for (serial, version, problem) in [
        (8, "1.0.1", Problem::DamagedPackage),
        (9, "1.1.0", Problem::DamagedPackage),
        (10, "0.9.9", Problem::NoUpdate),
        (10, "1.0.1+other-build", Problem::NoUpdate),
    ] {
        let mut next = m.clone();
        next.version = version.into();
        s.repositories
            .insert(TEST_REPO.into(), signed_repo(&k, None, serial, vec![next]));
        if problem == Problem::DamagedPackage {
            assert_problem(s.selected(false), problem);
        }
        assert_problem(
            s.install_with(TEST_REPO, LIFT, true, |_, _, _| {
                panic!("must reject before download")
            }),
            problem,
        );
        assert_eq!(s.installed[LIFT].manifest.version, m.version);
    }
}

#[test]
fn dependent_protection_does_not_trust_unsigned_edits() {
    let (mut consumer, bytes) = artifact();
    consumer.links.dependencies =
        crate::plugins::dependencies::Required::Legacy(vec![EVENING.into()]);
    let k = PKey::generate_ed25519().unwrap();
    let mut s = State::default();
    s.repositories
        .insert(OFFICIAL.into(), repository::official().unwrap());
    s.repositories
        .insert(TEST_REPO.into(), signed_repo(&k, None, 1, vec![consumer]));
    s.install_with(TEST_REPO, LIFT, false, |_, _, _| {
        Ok((bytes.clone(), sign(&k, &bytes)))
    })
    .unwrap();
    let issue = s.issue_detail(&s.installed[LIFT].manifest).unwrap();
    assert_eq!(issue.code, "dependency");
    assert!(issue.message.contains("Install and enable Evening Paper"));
    s.install(OFFICIAL, EVENING, false).unwrap();
    assert_problem(s.enable(LIFT, true), Problem::Dependency);
    s.enable(EVENING, true).unwrap();
    s.enable(LIFT, true).unwrap();
    let (_, ids) = s.snapshot(false).unwrap();
    assert_eq!(ids, [EVENING, LIFT]);
    assert_problem(s.enable(EVENING, false), Problem::InUse);
    assert_problem(s.uninstall(EVENING), Problem::InUse);
    // A damaged record has no authority to pin someone else's installation.
    s.installed.get_mut(LIFT).unwrap().key = "00".repeat(32);
    assert!(s.enable(EVENING, false).is_ok() && s.uninstall(EVENING).is_ok());
}

#[test]
fn running_revision_identifies_the_admitted_source_manifest_and_effective_config() {
    // Same ID, same signed operation bytes, across a publisher replacement and
    // a version-only update. Never derive the old session's name from a new row.
    let (mut m, bytes) = artifact();
    let mut s = enabled_library();
    let active = |s: &State| {
        let (_, mut report) = Selected::default().with_state(s, false).unwrap();
        assert_eq!(report.len(), 1);
        report.pop().unwrap()
    };
    let running = active(&s);
    let original = serde_json::to_value(&running).unwrap();
    assert_eq!(original.as_object().unwrap().len(), 3);
    assert_eq!(original["id"], LIFT);
    assert_eq!(original["name"], m.name);
    assert_eq!(original["revision"].as_str().unwrap().len(), 64);

    s.uninstall(LIFT).unwrap();
    let signer = PKey::generate_ed25519().unwrap();
    s.repositories.insert(
        TEST_REPO.into(),
        signed_repo(&signer, None, 1, vec![m.clone()]),
    );
    let package = |_: &State, _: &Source, _: &Manifest| Ok((bytes.clone(), sign(&signer, &bytes)));
    s.install_with(TEST_REPO, LIFT, false, package).unwrap();
    s.enable(LIFT, true).unwrap();
    let replacement = active(&s);
    assert_eq!(replacement.id, running.id);
    assert_ne!(replacement.revision, running.revision);

    m.version = "1.1.0".into();
    s.repositories.insert(
        TEST_REPO.into(),
        signed_repo(&signer, None, 2, vec![m.clone()]),
    );
    // A catalog refresh alone doesn't replace the admitted operation.
    assert_eq!(active(&s), replacement);
    s.install_with(TEST_REPO, LIFT, true, package).unwrap();
    let updated = active(&s);
    assert_ne!(updated.revision, replacement.revision);
    let default = m
        .settings
        .iter()
        .find(|s| s.key == "strength")
        .unwrap()
        .default
        .clone();
    s.configure(LIFT, strength(default)).unwrap();
    assert_eq!(active(&s), updated); // implicit and explicit defaults are equivalent
    s.configure(LIFT, strength(json!(0))).unwrap();
    assert_ne!(active(&s).revision, updated.revision);
    assert_eq!(serde_json::to_value(running).unwrap(), original);
}

#[test]
fn signed_channels_are_scoped_and_cannot_downgrade() {
    let key = PKey::generate_ed25519().unwrap();
    let (mut stable, bytes) = artifact();
    stable.version = "1.0.0".into();
    let mut preview = stable.clone();
    preview.version = "2.0.0-rc.1".into();
    let dir = tempfile::tempdir().unwrap();
    let load = |_: &State, _: &Source, _: &Manifest| Ok((bytes.clone(), sign(&key, &bytes)));
    change_at(dir.path(), CLIENT, |s| {
        s.repositories.insert(
            TEST_REPO.into(),
            signed_repo(&key, None, 1, vec![preview.clone(), stable.clone()]),
        );
        s.install_with(TEST_REPO, LIFT, false, load)?;
        assert_eq!(s.installed[LIFT].manifest.version, stable.version);
        assert_problem(
            s.install_with(TEST_REPO, LIFT, true, load),
            Problem::NoUpdate,
        );
        s.set_channel(TEST_REPO, LIFT, true)?;
        assert!(!s.previews(OFFICIAL, LIFT) && !s.previews(TEST_REPO, EVENING));
        Ok(())
    })
    .unwrap();
    change_at(dir.path(), CLIENT, |s| {
        assert!(s.previews(TEST_REPO, LIFT));
        s.install_with(TEST_REPO, LIFT, true, load)?;
        assert_eq!(s.installed[LIFT].manifest.version, preview.version);
        s.set_channel(TEST_REPO, LIFT, false)?;
        assert_problem(
            s.install_with(TEST_REPO, LIFT, true, load),
            Problem::NoUpdate,
        );
        s.verify_installed(LIFT)
    })
    .unwrap();
    let s = read_at(dir.path(), CLIENT).unwrap();
    assert!(!s.previews(TEST_REPO, LIFT));
    s.verify_installed(LIFT).unwrap();
}

#[test]
fn signed_lut_stack_preserves_both_depths_and_all_verified_owners() -> Result<()> {
    let mut state = enabled_library();
    state.install(OFFICIAL, EVENING, false)?;
    state.configure(LIFT, strength(json!(37)))?;
    let one = |state: &State| {
        let selected = state.selected(false).unwrap();
        FilterStages::from(selected.filter.unwrap()).table.unwrap()
    };
    let lift = one(&state);
    state.enable(LIFT, false)?;
    state.enable(EVENING, true)?;
    let evening = one(&state);
    // Check the order explicitly. The second enable is not the order key.
    state.enable(LIFT, true)?;
    let (selected, active) = Selected::default().with_state(&state, false)?;
    assert_eq!(
        active.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        [EVENING, LIFT]
    );
    let stages = FilterStages::from(selected.filter.unwrap());
    assert_eq!(stages.signed, [EVENING, LIFT]);
    let combined = stages.table.unwrap();
    for ten in [false, true] {
        let depth = if ten { 1024 } else { 256 };
        let a = evening.video_table(ten);
        let b = lift.video_table(ten);
        let out = combined.video_table(ten);
        for i in 0..depth {
            assert_eq!(out[i], b[a[i] as usize]);
        }
        assert!((0..depth).any(|i| out[i] != a[b[i] as usize]));
    }
    let duplicate = Selected {
        filter: Some(Filter::Signed(LIFT.into(), lift)),
        pad: None,
    };
    assert!(duplicate.with_state(&state, false).is_err());
    state.installed.get_mut(EVENING).unwrap().bytes.clear();
    assert!(Selected::default().with_state(&state, false).is_err());
    Ok(())
}

#[test]
fn signed_exclusive_filter_and_conflicts_are_checked_in_both_directions() -> Result<()> {
    use crate::plugins::claims::Mode;
    for explicit in [false, true] {
        let (mut m, bytes) = artifact();
        let error = if explicit {
            m.claims.video_filter = Some(Mode::Exclusive);
            Problem::ExclusiveFilter
        } else {
            m.conflicts.push(EVENING.into());
            Problem::Conflict
        };
        let k = PKey::generate_ed25519()?;
        let mut state = State::default();
        state
            .repositories
            .insert(OFFICIAL.into(), repository::official()?);
        state
            .repositories
            .insert(TEST_REPO.into(), signed_repo(&k, None, 1, vec![m]));
        state.install_with(TEST_REPO, LIFT, false, |_, _, _| {
            Ok((bytes.clone(), sign(&k, &bytes)))
        })?;
        state.install(OFFICIAL, EVENING, false)?;
        state.enable(LIFT, true)?;
        assert_problem(state.enable(EVENING, true), error);
        assert!(!state.installed[EVENING].enabled);
        if explicit {
            let manual = Selected {
                filter: Some(Filter::Grayscale),
                pad: None,
            };
            assert_problem(manual.with_state(&state, false), Problem::ExclusiveFilter);
        }
        state.enable(LIFT, false)?;
        state.enable(EVENING, true)?;
        assert_problem(state.enable(LIFT, true), error);
        state.installed.get_mut(LIFT).unwrap().enabled = true;
        assert_problem(state.selected(false), error);
    }
    Ok(())
}

#[test]
fn verified_face_maps_follow_dependencies_and_honor_exclusive_claims() -> Result<()> {
    use crate::{
        FaceMap,
        plugins::{PAD_CONTRACT, claims::Mode, dependencies::Required},
    };
    let dependency = "z.pad";
    let consumer = "a.pad";
    let key = PKey::generate_ed25519()?;
    for exclusive in [false, true] {
        let mut manifests = Vec::new();
        let mut artifacts = Vec::new();
        for (id, buttons) in [(dependency, [2, 1, 3, 0]), (consumer, [1, 0, 3, 2])] {
            let mut m = artifact().0;
            m.id = id.into();
            m.contract = PAD_CONTRACT.into();
            m.settings.clear();
            if id == consumer {
                m.links.dependencies = Required::Legacy(vec![dependency.into()]);
            } else if exclusive {
                m.claims.face_map = Some(Mode::Exclusive);
            }
            let mut bytes = format!("streaming-module/1\n{PAD_CONTRACT}\n{id}\n").into_bytes();
            bytes.extend(buttons);
            m.sha256 = hex::encode(sha256(&bytes));
            artifacts.push((id, bytes));
            manifests.push(m);
        }
        let mut s = State::default();
        s.repositories
            .insert(TEST_REPO.into(), signed_repo(&key, None, 1, manifests));
        for (id, bytes) in artifacts {
            s.install_with(TEST_REPO, id, false, |_, _, _| {
                Ok((bytes.clone(), sign(&key, &bytes)))
            })?;
        }
        assert_problem(s.enable(consumer, true), Problem::Dependency);
        s.enable(dependency, true)?;
        if exclusive {
            assert_problem(s.enable(consumer, true), Problem::ExclusiveMap);
            let first = s.selected(true)?.pad.unwrap().1;
            assert_problem(FaceMap::SWAP.followed_by(first), Problem::ExclusiveMap);
            assert_eq!(
                s.installed[dependency].manifest.conflicting_preference(),
                "faceSwap"
            );
        } else {
            s.enable(consumer, true)?;
            let (selected, report) = Selected::default().with_state(&s, true)?;
            assert_eq!(
                report.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
                [dependency, consumer]
            );
            let composed = selected.pad.unwrap().1;
            let first = FaceMap::parse(&[2, 1, 3, 0]).unwrap();
            for face in 0..16 {
                let input = 0x8431_0a05 | face << 12;
                assert_eq!(
                    composed.apply(input),
                    FaceMap::SWAP.apply(first.apply(input))
                );
            }
            assert_problem(s.selected(false), Problem::Incompatible);
        }
    }
    Ok(())
}

#[test]
fn automatic_update_rechecks_consent_and_keeps_current_settings() -> Result<()> {
    let (mut manifest, bytes) = artifact();
    manifest.version = "1.0.0".into();
    let key = PKey::generate_ed25519()?;
    let payload = || (bytes.clone(), sign(&key, &bytes));
    let dir = tempfile::tempdir()?;
    change_at(dir.path(), CLIENT, |s| {
        s.repositories.insert(
            TEST_REPO.into(),
            signed_repo(&key, None, 1, vec![manifest.clone()]),
        );
        s.install_with(TEST_REPO, LIFT, false, |_, _, _| Ok(payload()))?;
        s.enable(LIFT, true)?;
        manifest.version = "1.1.0".into();
        s.repositories.insert(
            TEST_REPO.into(),
            signed_repo(&key, None, 2, vec![manifest.clone()]),
        );
        Ok(())
    })?;
    let snapshot = read_at(dir.path(), CLIENT)?;
    assert!(automatic::eligible(&snapshot, TEST_REPO, LIFT)?);
    assert!(!automatic::eligible(&snapshot, TEST_REPO, EVENING)?);
    let mut current = read_at(dir.path(), CLIENT)?;
    current.set_channel(TEST_REPO, LIFT, true)?;
    assert_problem(
        automatic::apply(&mut current, &snapshot, TEST_REPO, LIFT, payload()),
        Problem::Busy,
    );
    current.set_channel(TEST_REPO, LIFT, false)?;
    current.enable(LIFT, false)?;
    current.configure(LIFT, strength(json!(42)))?;
    assert!(
        automatic::apply(
            &mut current,
            &snapshot,
            TEST_REPO,
            LIFT,
            (bytes.clone(), vec![0; 64])
        )
        .is_err()
    );
    assert_eq!(current.installed[LIFT].manifest.version, "1.0.0");
    automatic::apply(&mut current, &snapshot, TEST_REPO, LIFT, payload())?;
    assert_eq!(current.installed[LIFT].manifest.version, "1.1.0");
    assert!(!current.installed[LIFT].enabled);
    assert_eq!(current.installed[LIFT].config, strength(json!(42)));
    current.verify_installed(LIFT)?;
    manifest.version = "1.2.0".into();
    manifest.contract = super::super::PAD_CONTRACT.into();
    manifest.settings.clear();
    current
        .repositories
        .insert(TEST_REPO.into(), signed_repo(&key, None, 3, vec![manifest]));
    assert_problem(
        automatic::eligible(&current, TEST_REPO, LIFT),
        Problem::ReviewRequired,
    );
    Ok(())
}
