// Independent local libraries and the real native worker loop. The presenter
// input and atlas stay in memory so no display or device grant is necessary.
use super::*;
use streaming_client_plugins::{FilterStages, Paths};

#[test]
#[ignore = "run alone with STREAMING_TEST_LOCAL_PLAYER and a C compiler"]
fn isolated_sampled_overlay_stack() -> Result<()> {
    assert!(std::env::var_os("STREAMING_TEST_LOCAL_PLAYER").is_some());
    let root = tempfile::tempdir()?;
    let base = root.path().canonicalize()?;
    let _client =
        crate::Application::new("Sampled", "org.example.sampled").initialize_with_paths(Paths {
            private_data: Some(base.clone()),
            bundled_plugins: None,
        })?;
    let manager = crate::application::manager();
    for (kind, suffix) in [(1, "badge"), (2, "luma"), (3, "color")] {
        let binding = base.join(format!("{suffix}.json"));
        let library = base.join(format!("{suffix}.so"));
        let spec = serde_json::json!({
            "id": format!("core.video-filter.{suffix}"), "name": suffix,
            "version": "1.0.0", "contract": "video-filter/1"
        });
        std::fs::write(&binding, serde_json::to_vec(&spec)?)?;
        assert!(
            crate::fixture_compiler()?
                .current_dir(env!("CARGO_MANIFEST_DIR"))
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-shared",
                    "-fPIC",
                    "-I../client/include"
                ])
                .arg(format!("-DKIND={kind}"))
                .args(["native/tests/sampled_layers.c", "-o"])
                .arg(&library)
                .status()?
                .success()
        );
        manager.request(&[
            "install-native",
            binding.to_str().unwrap(),
            library.to_str().unwrap(),
        ])?;
        manager.set_enabled(&format!("local.video-filter.{suffix}"), true)?;
    }
    let _scope = authority::playback(false, true)?;
    let mode = Mode::parse("256x256x60")?;
    let profile = Profile(1, false);
    let open = || -> Result<Vec<Filter>> {
        let stages = FilterStages::from(manager.managed(false)?.0.filter.unwrap());
        assert_eq!(stages.local.len(), 3);
        stages
            .local
            .into_iter()
            .map(|f| Filter::open(f.image, f.config, mode, profile))
            .collect()
    };
    {
        let mut workers = open()?;
        assert!(Overlay::select(mode, profile, false, &mut workers)?.is_none());
        let mut bytes = vec![96; profile.size(mode)];
        for filter in &mut workers {
            filter.apply(&mut bytes, Default::default())?;
        }
        assert_eq!(&bytes[..3], &[1, 2, 3]);
        assert!(bytes[3..].iter().all(|v| *v == 96));
    }
    let mut workers = open()?;
    let mut overlay = Overlay::select(mode, profile, true, &mut workers)?.unwrap();
    assert!(workers.is_empty() && overlay.wants_color());
    assert_eq!(overlay.layers.len(), 3);
    let mut tiles = vec![0; ATLAS_WORDS];
    let mut poll = |input| {
        // SAFETY: callers borrow the three live planes for one sample or
        // pass null to drain replies. The host owns all tile storage.
        unsafe {
            Overlay::sample(
                std::ptr::from_mut(&mut overlay).cast(),
                input,
                2,
                tiles.as_mut_ptr(),
                tiles.len(),
            );
        }
        if tiles[0] == 0 {
            [0; 3]
        } else {
            let first = tiles[1] as usize;
            [tiles[first], tiles[first + 1], tiles[first + 2]]
        }
    };
    for (value, expected) in [
        (96, [0xffaa0060, 0xffbb0060, 0xffcc0060]),
        (97, [0xffaa0061, 0, 0xffcc0061]), // Invalid count retires only luma v2.
        (98, [0xffaa0062, 0, 0]),          // A healthy YUV layer clears its own content.
        (99, [0xffaa0063, 0, 0xffcc0063]),
    ] {
        let planes = [vec![value; 65536], vec![44; 16384], vec![166; 16384]];
        let src = planes.each_ref().map(|p| SamplePlane {
            data: p.as_ptr(),
            bytes: p.len(),
        });
        poll(src.as_ptr());
        let deadline = Instant::now() + Duration::from_secs(3);
        while poll(std::ptr::null()) != expected {
            assert!(
                Instant::now() < deadline,
                "missing sampled layers for {value}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(poll(std::ptr::null()), expected);
    }
    authority::rotate();
    assert_eq!(poll(std::ptr::null()), [0; 3]);
    eprintln!(
        "PASS three local workers, full-frame fallback, luma v1, luma v2, YUV, invalid sibling retirement, clear, restore and revoke"
    );
    Ok(())
}
