use super::*;

#[test]
fn sparse_layout_ranks_only_attached_devices_without_moving_permissions() -> Result<()> {
    let saved = [pad(b"one", b""), pad(b"two", b""), pad(b"three", b"")];
    let selected = Approval::new("core.controller-source.assist", [1; 32], Some("1.0.0"));
    let mut profile = Profile::fresh()?;
    let views = profile.views(&saved, Some(&selected))?;
    profile.apply(
        request(
            &views,
            &[(0, true, false), (1, true, true), (2, false, false)],
        ),
        &saved,
        Some(&selected),
    )?;
    let routes = |pads: &[Hardware]| -> Result<Vec<_>> {
        Ok(profile
            .plan(pads, Some(&selected))?
            .into_iter()
            .map(|p| (p.rank, p.visible, p.telemetry))
            .collect())
    };
    assert!(routes(&[])?.is_empty());
    assert_eq!(routes(&saved[1..2])?, [(0, true, true)]);
    assert_eq!(routes(&[pad(b"new", b"")])?, [(0, true, false)]);
    assert_eq!(
        routes(&[
            pad(b"new", b""),
            pad(b"three", b""),
            pad(b"two", b""),
            pad(b"extra", b"")
        ])?,
        [
            (2, true, false),
            (1, false, false),
            (0, true, true),
            (3, true, false)
        ]
    );
    assert_eq!(
        routes(&saved)?,
        [(0, true, false), (1, true, true), (2, false, false)]
    );
    Ok(())
}

#[test]
fn shared_launcher_fixture_retains_anonymous_ordinals_after_unplug() -> Result<()> {
    let mut profile = Profile {
        salt: hex::encode((0u8..32).collect::<Vec<_>>()),
        revision: 0,
        controllers: Vec::new(),
    };
    let mut attachments = Attachments::default();
    let devices = attachments.resolve(vec![(10, pad(b"", b"")), (20, pad(b"", b""))]);
    let views = profile.views(&devices, None)?;
    assert_eq!(views[0].1.key, "b0a56df4c9f7a38e128e1ee0a6b068f5");
    assert_eq!(views[1].1.key, "819e4d865d8c4391a86da1cd3b4fd19d");
    profile.apply(
        request(&views, &[(0, true, false), (1, false, false)]),
        &devices,
        None,
    )?;
    let devices = attachments.resolve(vec![(20, pad(b"", b""))]);
    assert!(!profile.plan(&devices, None)?[0].visible);
    let devices = attachments.resolve(vec![(20, pad(b"", b"")), (30, pad(b"", b""))]);
    let plan = profile.plan(&devices, None)?;
    assert!(!plan[0].visible && plan[1].visible);
    Ok(())
}

fn pad(serial: &[u8], path: &[u8]) -> Hardware {
    Hardware::new(0x054c, 0x0ce6, Family::PlayStation, serial, path)
}

fn request(views: &[(View, Entry)], edits: &[(usize, bool, bool)]) -> Request {
    let controllers = edits
        .iter()
        .map(|&(index, visible, telemetry)| Edit {
            id: views[index].0.id.clone(),
            visible,
            telemetry,
        })
        .collect();
    Request { controllers }
}

#[test]
fn two_identical_model_pads_survive_reordered_enumeration_and_restart() -> Result<()> {
    let first = [
        pad(b"test-alpha", b"/dev/fixture-a"),
        pad(b"test-beta", b"/dev/fixture-b"),
    ];
    let root = tempfile::tempdir()?;
    let mut profile = Profile::fresh()?;
    let selected = Approval::new("core.controller-source.assist", [1; 32], Some("1.0.0"));
    let views = profile.views(&first, Some(&selected))?;
    assert!(
        views
            .iter()
            .all(|(v, _)| valid_hex(&v.id, 16) && v.telemetry_available && !v.telemetry)
    );
    assert_ne!(views[0].0.id, views[1].0.id);
    let other = Profile::fresh()?.views(&first, Some(&selected))?;
    assert_ne!(views[0].0.id, other[0].0.id);
    let save = || request(&views, &[(1, true, true), (0, false, false)]);
    profile.apply(save(), &first, Some(&selected))?;
    assert!(profile.apply(save(), &first, Some(&selected)).is_err());
    profile.write(root.path())?;
    let stored = fs::read_to_string(root.path().join(FILE))?;
    assert!(
        !stored.contains("test-alpha")
            && !stored.contains("test-beta")
            && !stored.contains("/dev/")
    );
    assert!(!stored.contains(&views[0].0.id));
    let mut restarted = Profile::read(root.path())?.unwrap();
    let second = [
        pad(b"test-beta", b"/dev/new-1"),
        pad(b"test-alpha", b"/dev/new-2"),
    ];
    let plan = restarted.plan(&second, Some(&selected))?;
    assert!(plan[0].visible && plan[0].telemetry && !plan[1].visible && !plan[1].telemetry);
    assert_eq!((plan[0].rank, plan[1].rank), (0, 1));
    let plan = restarted.plan(&first, None)?;
    assert_eq!((plan[0].rank, plan[1].rank), (1, 0));
    assert!(plan.iter().all(|p| !p.telemetry));
    let policy = restarted.policy();
    assert!(!policy.to_string().contains("assist") && !policy.to_string().contains("approval"));
    assert_eq!(policy["controllers"][0]["visible"], true);
    assert_eq!(policy["controllers"][1]["visible"], false);
    let connected = &second[..1];
    let latest = restarted.views(connected, Some(&selected))?;
    restarted.apply(
        request(&latest, &[(0, true, false)]),
        connected,
        Some(&selected),
    )?;
    restarted.write(root.path())?;
    let revoked = Profile::read(root.path())?
        .unwrap()
        .plan(&first, Some(&selected))?;
    assert!(!revoked[0].visible && !revoked[1].telemetry);
    Ok(())
}

#[test]
fn stale_device_set_changed_image_or_ambiguous_identity_cannot_transfer_approval() -> Result<()> {
    let mut profile = Profile::fresh()?;
    let pads = [pad(b"alpha", b"/1"), pad(b"beta", b"/2")];
    let selected = Approval::new("core.controller-source.assist", [1; 32], Some("1.0.0"));
    let updated = Approval::new("core.controller-source.assist", [2; 32], Some("1.0.0"));
    let changed = Approval::new("core.controller-source.other", [1; 32], Some("1.0.0"));
    let revision = Approval::new("core.controller-source.assist", [1; 32], Some("1.0.1"));
    let views = profile.views(&pads, Some(&selected))?;
    let save = || request(&views, &[(0, true, true), (1, true, false)]);
    let replacement = [pad(b"alpha", b"/1"), pad(b"gamma", b"/2")];
    assert!(
        profile
            .apply(save(), &replacement, Some(&selected))
            .is_err()
    );
    assert!(profile.apply(save(), &pads[..1], Some(&selected)).is_err());
    assert!(profile.apply(save(), &pads, Some(&updated)).is_err());
    assert!(profile.apply(save(), &pads, Some(&changed)).is_err());
    assert!(profile.apply(save(), &pads, Some(&revision)).is_err());
    assert!(profile.apply(save(), &pads, None).is_err());
    assert!(
        profile
            .apply(
                request(&views, &[(0, true, true), (0, true, false)]),
                &pads,
                Some(&selected)
            )
            .is_err()
    );
    assert!(
        profile
            .apply(
                request(&views, &[(0, false, true), (1, true, false)]),
                &pads,
                Some(&selected)
            )
            .is_err()
    );
    profile.apply(save(), &pads, Some(&selected))?;
    for provider in [&changed, &updated, &revision] {
        assert!(
            profile
                .plan(&pads, Some(provider))?
                .iter()
                .all(|p| !p.telemetry)
        );
    }
    for devices in [
        [pad(b"alpha", b"/1"), pad(b"alpha", b"/2")],
        [pad(b"", b"/1"), pad(b"", b"/2")],
        [pad(b"", b""), pad(b"", b"")],
    ] {
        let aliases = profile.views(&devices, Some(&selected))?;
        assert_ne!(aliases[0].0.id, aliases[1].0.id);
        assert!(
            aliases
                .iter()
                .all(|(v, _)| !v.telemetry && !v.telemetry_available)
        );
        assert!(
            profile
                .apply(
                    request(&aliases, &[(0, true, true), (1, true, false)]),
                    &devices,
                    Some(&selected)
                )
                .is_err()
        );
    }
    Ok(())
}

#[test]
fn malformed_profile_fails_closed() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut profile = Profile::fresh()?;
    profile.salt = "0".repeat(63);
    profile.write(root.path())?;
    assert!(Profile::read(root.path()).is_err());
    let mut profile = Profile::fresh()?;
    let route = Route {
        id: "a".repeat(32),
        visible: true,
        approval: None,
    };
    profile.controllers = vec![route.clone(), route];
    profile.write(root.path())?;
    assert!(Profile::read(root.path()).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let other = tempfile::tempdir()?;
        Profile::fresh()?.write(root.path())?;
        let path = root.path().join(FILE);
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
        symlink(&path, other.path().join(FILE))?;
        assert!(Profile::read(other.path()).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(Profile::read(root.path()).is_err());
    }
    Ok(())
}

#[test]
fn queued_telemetry_checks_the_durable_revision_before_callback() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut profile = Profile::fresh()?;
    profile.write(root.path())?;
    let lease = Lease::at(root.path().to_owned(), &profile)?;
    let mut calls = 0;
    lease.dispatch(|| {
        calls += 1;
        Ok(())
    })?;
    let save = control_lock(root.path())?;
    save.try_lock()?;
    profile.revision += 1;
    profile.write(root.path())?;
    save.unlock()?;
    assert!(
        lease
            .dispatch(|| {
                calls += 1;
                Ok(())
            })
            .is_err()
    );
    assert_eq!(calls, 1);
    Ok(())
}
