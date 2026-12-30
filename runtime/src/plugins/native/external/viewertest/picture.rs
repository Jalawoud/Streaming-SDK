// Same light-meter library in the trusted and SDK User processes. Its next
// correlation tag proves that the result callback consumed the sampled YUV.
use super::*;
use crate::video::{Mode, Profile};

const LIGHT: &str = "core.session-hooks.light";

fn read(hook: &mut Hook, now: u64, expected: u32, picture: bool) {
    let (tx, _rx) = std::sync::mpsc::sync_channel(1);
    let mut polled = false;
    hook.active.poll(
        now,
        &mut [0; 2048],
        &tx,
        |_, _| panic!("outbound message"),
        |_| panic!("outbound call"),
        |tag, bytes| {
            polled = true;
            assert_eq!(tag, expected);
            let reply = hook.scope.request(&hook.stop, tag, bytes)?.unwrap();
            let parsed: serde_json::Value = serde_json::from_slice(&reply)?;
            assert_eq!(parsed.get("picture").is_some(), picture);
            assert!(parsed.get("samples").is_none());
            Ok(Some(reply))
        },
    );
    assert!(polled);
}

#[test]
#[ignore = "requires SDK worker isolation and a C11 compiler"]
fn isolated_viewer_picture() -> Result<()> {
    let root = tempfile::tempdir()?;
    build_examples(root.path())?;
    let binary = root
        .path()
        .join("light/core-plugins")
        .join(format!("{LIGHT}.{}", std::env::consts::DLL_EXTENSION));
    let digest = openssl::sha::sha256(&fs::read(&binary)?);
    eprintln!("light SHA256 {}", hex::encode(digest));
    let mode = Mode {
        width: 513,
        height: 259,
        fps: 60,
    };
    for sandbox in [false, true] {
        let (_tmp, manager) = packages(root.path(), [("light", true), ("center", true)])?;
        for name in ["h264", "av1-444", "hevc10-hdr", "av110-444"] {
            let profile = Profile::parse(name).unwrap();
            let viewer = Arc::new(Viewer::default());
            let mut bytes = vec![100; profile.size(mode)];
            let mean = if profile.ten() {
                for sample in bytes.as_chunks_mut::<2>().0 {
                    *sample = 997_u16.to_le_bytes();
                }
                997
            } else {
                100
            };
            let mut denied = Hook::open(&manager, &viewer, LIGHT, sandbox)?;
            denied.step(1000, "snapshot", false);
            assert!(!viewer.picture_download_required());
            viewer.observe_picture(mode, profile, &bytes);
            assert!(denied.scope.picture_snapshot().is_none());
            drop(denied);
            let mut light = Hook::open(&manager, &viewer, LIGHT, sandbox)?;
            let mut center = Hook::open(&manager, &viewer, "core.session-hooks.center", sandbox)?;
            if sandbox {
                assert!(!Arc::ptr_eq(
                    &surface::channel(&light),
                    &surface::channel(&center)
                ));
            }
            light.step(1000, "snapshot", true);
            center.step(1000, "snapshot", true);
            assert!(viewer.picture_download_required());
            read(&mut light, 51_000, 0, false);
            viewer.observe_picture(mode, profile, &bytes);
            assert!(center.scope.picture_snapshot().is_none());
            read(&mut light, 101_000, 0, true);
            read(&mut light, 151_000, mean + 1, false);
            light.scope.answer("revoke");
            assert!(
                light
                    .scope
                    .request(&light.stop, 1, br#"{"op":"snapshot"}"#)
                    .is_err()
            );
            eprintln!(
                "isolated={sandbox} {name} mean={mean} consent, peer isolation, result, withdrawal verified"
            );
        }
    }
    Ok(())
}
