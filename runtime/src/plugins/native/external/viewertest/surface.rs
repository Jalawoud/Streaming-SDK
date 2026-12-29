// The exact same two images run in native mode and separate SDK workers.
// Check the visible glyphs and the target's own pixels, not just a receipt.
use super::*;

pub(super) fn menu_line(pixels: &[u8], enabled: bool) -> usize {
    let glyphs = [
        0o72222, 0o25552, 0o34553, 0o34553, 0o44447, 0o74647, 0, 0o65556, 0o25552, 0o72222,
    ];
    let mut lit = 0;
    for y in 0..5 {
        for x in 0..64 {
            let mask = glyphs.get(x / 4).copied().unwrap_or_default();
            let ink = enabled && x % 4 != 3 && (mask & (1 << (14 - y * 3 - x % 4))) != 0;
            assert_eq!(pixels[(y + 8) * 64 + x], if ink { 220 } else { 16 });
            lit += usize::from(ink);
        }
    }
    lit
}

pub(super) fn dot(pixels: &[u8]) -> usize {
    pixels.iter().filter(|v| **v == 235).count()
}

pub(super) fn render(filters: &mut Plugins<VideoFilter>) -> Result<Vec<u8>> {
    let front = filters
        .answer("video-filter", |_| true)
        .expect("visible filter");
    let mut pixels = vec![16; 64 * 32 * 3 / 2];
    filters[front].filter(&mut pixels, &FrameMeta::default())?;
    Ok(pixels)
}

pub(super) fn channel(hook: &Hook) -> Arc<super::super::Channel> {
    hook.active
        .module()
        .external_owner::<super::super::Owner>()
        .unwrap()
        ._channel
        .clone()
}

pub(super) fn filters(
    manager: &Manager,
    sandbox: bool,
    count: usize,
) -> Result<Plugins<VideoFilter>> {
    let arranged = manager.preferences().arrange(Slot::VideoFilter)?;
    let auth: abi::Authorize = if sandbox { isolated } else { dispatch };
    // SAFETY: only the two local fixtures in this temporary profile.
    let factories = unsafe { abi::Factories::load_with(Slot::VideoFilter, arranged, Some(auth))? };
    let filters = Factories::<VideoFilter>(factories, PhantomData).open(
        Open {
            width: 64,
            height: 32,
            fps: 60,
            format: 1,
            ..Default::default()
        },
        ptr::null_mut(),
        0,
    )?;
    assert_eq!(filters.chain("video-filter").count(), count);
    for filter in filters.iter() {
        assert_eq!(
            super::super::image_digest(filter.module()).is_some(),
            sandbox
        );
    }
    Ok(filters)
}

pub(super) fn run(root: &Path, sandbox: bool) -> Result<()> {
    for case in [
        "producer", "renderer", "decline", "deny", "allow", "retired",
    ] {
        let has_beacon = case != "renderer";
        let has_palette = case != "producer";
        let (_tmp, manager) = packages(root, [("beacon", has_beacon), ("palette", has_palette)])?;
        let state = Arc::new(Viewer::default());
        let mut filters = filters(
            &manager,
            sandbox,
            usize::from(has_beacon) + usize::from(has_palette),
        )?;
        let mut beacon = has_beacon
            .then(|| Hook::open(&manager, &state, "core.session-hooks.beacon", sandbox))
            .transpose()?;
        let mut palette = has_palette
            .then(|| -> Result<_> {
                let hook = Hook::open(&manager, &state, "core.session-hooks.palette", sandbox)?;
                let keys = open::<Desktop>(
                    &manager,
                    Slot::Desktop,
                    "core.desktop-input.palette",
                    sandbox,
                )?;
                Ok((hook, keys))
            })
            .transpose()?;
        if let Some(provider) = &mut beacon {
            assert_eq!(dot(&render(&mut filters)?), 21);
            provider.step(1000, "snapshot", true);
            provider.step(51000, "contribute", true);
            provider.step(101000, "snapshot", true);
            assert_eq!(dot(&render(&mut filters)?), 21);
        }
        let mut lit = 0;
        if let Some((renderer, _)) = &mut palette {
            renderer.step(120000, "snapshot", case != "decline");
            let start = render(&mut filters)?;
            assert_eq!(start[0], 220);
            lit = menu_line(&start, has_beacon && case != "decline");
            renderer.step(2120000, "snapshot", case != "decline");
            let later = render(&mut filters)?;
            assert_ne!(&start[..320], &later[..320]);
            assert_eq!(lit, menu_line(&later, has_beacon && case != "decline"));
        }
        if let (Some(provider), Some((renderer, keys))) = (&mut beacon, &mut palette)
            && case != "decline"
        {
            if sandbox {
                assert!(!Arc::ptr_eq(&channel(renderer), &channel(provider)));
            }
            // Polling can beat the next presentation. The exact row still
            // shown on screen must remain selectable across this refresh.
            renderer.step(2160000, "snapshot", true);
            command(keys, Scancode::F5);
            renderer.step(2170000, "activate", case != "deny");
            assert_eq!(renderer.ticket, 2);
            assert_eq!(dot(&render(&mut filters)?), 21);
            if case == "retired" {
                if sandbox {
                    drop(channel(renderer).process.lock().unwrap().take());
                    assert!(!renderer.active.active());
                    let retired = filters
                        .answer("video-filter", |i| i.id() == "core.video-filter.palette")
                        .unwrap();
                    assert!(filters.turn_off(retired));
                } else {
                    renderer.stop.stop();
                }
            }
            provider.step(2220000, "snapshot", true);
            let after = if case == "allow" { 0 } else { 21 };
            assert_eq!(dot(&render(&mut filters)?), after);
            if case == "allow" {
                provider.step(2270000, "withdraw", true);
                renderer.step(2320000, "snapshot", true);
                menu_line(&render(&mut filters)?, false);
                provider.step(2370000, "snapshot", true);
                provider.step(4220000, "contribute", true);
                renderer.step(4270000, "snapshot", true);
                assert_eq!(menu_line(&render(&mut filters)?, true), lit);
                eprintln!("menu surface isolated={sandbox} withdrawal=0 republished={lit}");
            } else {
                provider.step(2270000, "snapshot", true);
            }
            assert_eq!(dot(&render(&mut filters)?), after);
        }
        let seen = dot(&render(&mut filters)?);
        assert!(!state.visible());
        eprintln!(
            "menu surface isolated={sandbox} case={case} label_pixels={lit} dot_pixels={seen} graph=false"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires SDK worker isolation and a C11 compiler"]
fn isolated_viewer_menu_pair() -> Result<()> {
    let root = tempfile::tempdir()?;
    build_examples(root.path())?;
    let binary = root.path().join("beacon/core-plugins").join(format!(
        "core.video-filter.beacon.{}",
        std::env::consts::DLL_EXTENSION
    ));
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../client/examples/viewer");
    assert!(
        crate::fixture_compiler()?
            .current_dir(source)
            .args([
                "-std=c11",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-DBEACON_MENU_PAIR",
                "-shared",
                "-fPIC",
                "-I../../include",
                "beacon/beacon.c",
                "-o"
            ])
            .arg(&binary)
            .status()?
            .success()
    );
    eprintln!(
        "Beacon pair SHA256 {}",
        hex::encode(openssl::sha::sha256(&fs::read(&binary)?))
    );
    for sandbox in [false, true] {
        let (_tmp, manager) = packages(root.path(), [("beacon", true), ("palette", true)])?;
        let state = Arc::new(Viewer::default());
        let mut layers = filters(&manager, sandbox, 2)?;
        let mut producer = Hook::open(&manager, &state, "core.session-hooks.beacon", sandbox)?;
        let mut menu = Hook::open(&manager, &state, "core.session-hooks.palette", sandbox)?;
        let mut keys = open::<Desktop>(
            &manager,
            Slot::Desktop,
            "core.desktop-input.palette",
            sandbox,
        )?;
        if sandbox {
            assert!(!Arc::ptr_eq(&channel(&menu), &channel(&producer)));
        }
        producer.step(1000, "snapshot", true);
        producer.step(51000, "contributions", true);
        menu.step(120000, "snapshot", true);
        let first = render(&mut layers)?;
        assert_eq!(dot(&first), 21);
        command(&mut keys, Scancode::F4);
        menu.step(170000, "snapshot", true);
        let next = render(&mut layers)?;
        assert_ne!(&first[512..832], &next[512..832]);
        command(&mut keys, Scancode::F5);
        menu.step(220000, "activate", true);
        assert_eq!(menu.ticket, 2);
        assert_eq!(dot(&render(&mut layers)?), 21);
        producer.step(270000, "snapshot", true);
        let updated = render(&mut layers)?;
        assert_eq!(dot(&updated), 0);
        assert_eq!(updated.iter().filter(|&&v| v == 96).count(), 21);
        eprintln!(
            "paired menu isolated={sandbox} second choice changed 21 dot pixels from 235 to 96"
        );
    }
    Ok(())
}
