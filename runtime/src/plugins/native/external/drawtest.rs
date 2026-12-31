use super::super::*;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::{fs, process::Command};
use streaming_security::Mediator;

thread_local! {
    static TRAFFIC: Cell<(usize, usize, usize)> = const { Cell::new((0, 0, 0)) };
    #[cfg(target_os = "linux")]
    static SURFACES: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    static LEASES: RefCell<BTreeMap<String, Mediator>> = const { RefCell::new(BTreeMap::new()) };
}

#[cfg(target_os = "linux")]
pub(super) fn record_shared(layer: bool) {
    let (effects, layers) = SURFACES.get();
    SURFACES.set((effects + usize::from(!layer), layers + usize::from(layer)));
}

pub(super) fn record_request(size: usize) {
    let (calls, tx, rx) = TRAFFIC.get();
    TRAFFIC.set((calls + 1, tx + size, rx));
}

pub(super) fn record_response(size: usize) {
    let (calls, tx, rx) = TRAFFIC.get();
    TRAFFIC.set((calls, tx, rx + size));
}

impl Factories<VideoDraw> {
    #[cfg(target_os = "linux")]
    pub(crate) fn take_shared_draws() -> (usize, usize) {
        SURFACES.take()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn draw_fixture(root: &Path, name: &str) -> Result<()> {
        if name == "marker" {
            fs::write(
                root.join("video-draw.marker.json"),
                r#"{"contract":"video-draw/1","id":"core.video-draw.marker","name":"Moving marker"}"#,
            )?;
        }
        let file = root.join(format!("core.video-draw.{name}.so"));
        assert!(
            Command::new("cc")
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
                .arg(format!("native/tests/draw_vulkan_{name}.c"))
                .args(["-lGL", "-o"])
                .arg(&file)
                .status()?
                .success()
        );
        eprintln!(
            "external {name} SHA256 {}",
            openssl::sha::sha256(&fs::read(file)?)
                .iter()
                .map(|v| format!("{v:02x}"))
                .collect::<String>()
        );
        Ok(())
    }

    pub(crate) fn draw_package(root: &Path, name: &str) -> Result<()> {
        let role = if name == "pattern" {
            "video-source"
        } else {
            "video-draw"
        };
        let file = format!("{role}.{name}.json");
        let mut examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../client/examples/draw");
        if name == "upscale" {
            examples.push("cooperate");
        }
        fs::copy(examples.join(&file), root.join(file))?;
        if name == "menu" {
            let input = "desktop-input.menu.json";
            fs::copy(examples.join(input), root.join(input))?;
        }
        let binary = root.join(format!(
            "core.{role}.{name}.{}",
            std::env::consts::DLL_EXTENSION
        ));
        let mut cc = Command::new("cc");
        cc.current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "-std=c11",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-shared",
                "-I../client/include",
            ])
            .arg(examples.join(format!("{name}.c")));
        #[cfg(target_os = "linux")]
        cc.arg("-fPIC");
        if matches!(name, "warm" | "split" | "menu") {
            cc.arg("-lGL");
        }
        assert!(cc.arg("-o").arg(&binary).status()?.success());
        eprintln!(
            "external {name} SHA256 {}",
            openssl::sha::sha256(&fs::read(binary)?)
                .iter()
                .map(|v| format!("{v:02x}"))
                .collect::<String>()
        );
        Ok(())
    }

    pub(crate) fn draw_stack(root: &Path) -> Result<()> {
        for name in ["plan", "upscale"] {
            Self::draw_package(root, name)?;
        }
        let file = "video-draw.plan.json";
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../client/examples/draw/cooperate")
                .join(file),
            root.join(file),
        )?;
        Ok(())
    }

    pub(crate) fn set_plan(root: &Path, sharp: bool, deband: u32, dither: u32) -> Result<()> {
        let path = root.join("video-draw.plan.json");
        let mut binding: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        for field in binding["settings"].as_array_mut().unwrap() {
            field["default"] = match field["key"].as_str().unwrap() {
                "sharp" => sharp.into(),
                "deband" => deband.into(),
                "dither" => dither.into(),
                "enabled" => true.into(),
                name => panic!("unknown plan setting {name}"),
            };
        }
        fs::write(path, serde_json::to_vec(&binding)?)?;
        Ok(())
    }

    pub(crate) fn take_draw_traffic() -> (usize, usize, usize) {
        TRAFFIC.replace((0, 0, 0))
    }

    #[cfg(linux_pyrowave)]
    pub(crate) fn trusted_vulkan_with_probe(root: &Path) -> Result<Self> {
        fn select(slot: Slot, provider: &Provider) -> Result<abi::Dispatch> {
            if provider.id() == "core.video-draw.probe" {
                isolated(slot, provider)
            } else {
                assert_eq!(provider.id(), "core.video-draw.halves");
                let decision = dispatch(slot, provider)?;
                assert!(decision.external.is_none());
                Ok(decision)
            }
        }
        let slot = Slot::VideoDraw;
        let arranged = slot.arranged(root, &[])?;
        // SAFETY: only the test's local dual-backend callback is trusted.
        let factories = unsafe { abi::Factories::load_with(slot, arranged, Some(select))? };
        Ok(Self(factories, PhantomData))
    }

    pub(crate) fn plan_fixture(root: &Path, sandbox: bool) -> Result<(Self, Mediator)> {
        let (factory, mut grants) = Self::plan_group(root, sandbox)?;
        assert_eq!(grants.len(), 1);
        Ok((factory, grants.pop_first().unwrap().1))
    }

    pub(crate) fn plan_group(
        root: &Path,
        sandbox: bool,
    ) -> Result<(Self, BTreeMap<String, Mediator>)> {
        fn save(provider: &Provider, result: abi::Dispatch) -> abi::Dispatch {
            assert!(result.grants.allows("video-draw", 1, "effect-plan"));
            assert!(!result.grants.allows("video-draw", 1, "device"));
            LEASES.with_borrow_mut(|all| {
                all.insert(provider.id().into(), result.grants.clone());
            });
            result
        }
        fn brokered(slot: Slot, provider: &Provider) -> Result<abi::Dispatch> {
            let result = isolated(slot, provider)?;
            assert!(result.external.is_some());
            Ok(if provider.effect_plan {
                save(provider, result)
            } else {
                result
            })
        }
        fn trusted(slot: Slot, provider: &Provider) -> Result<abi::Dispatch> {
            // The independent Vulkan diagnostic layer always uses its own
            // worker. Only the selected plan changes execution mode.
            if !provider.effect_plan {
                return isolated(slot, provider);
            }
            let result = dispatch(slot, provider)?;
            assert!(result.external.is_none());
            Ok(save(provider, result))
        }
        LEASES.take();
        let arranged = Slot::VideoDraw.arranged(root, &[])?;
        let authorize: abi::Authorize = if sandbox { brokered } else { trusted };
        // SAFETY: the fixture is a locally compiled SDK example. Isolated
        // execution accepts callback tables from the host adapter only.
        let factories =
            unsafe { abi::Factories::load_with(Slot::VideoDraw, arranged, Some(authorize))? };
        Ok((Self(factories, PhantomData), LEASES.take()))
    }
}

#[cfg(any(target_os = "linux", all(windows, target_env = "gnu")))]
impl<Role> Factories<Role> {
    pub(crate) fn isolated_fixture(slot: Slot, root: &Path) -> Result<Self> {
        Self::isolated_selection(slot, slot.arranged(root, &[])?)
    }

    pub(crate) fn isolated_selection(slot: Slot, arranged: Arranged) -> Result<Self> {
        // SAFETY: isolated supplies only host-owned callback tables.
        let factories = unsafe { abi::Factories::load_with(slot, arranged, Some(isolated))? };
        assert!(
            !factories.is_empty(),
            "no {} worker loaded",
            slot.interface()
        );
        Ok(Self(factories, PhantomData))
    }
}

#[cfg(target_os = "linux")]
impl Plugins<Stream> {
    pub(crate) fn isolated_hooks(root: &Path, mode: Mode) -> Result<Self> {
        Factories::<Stream>::isolated_fixture(Slot::SessionHooks, root)?.open(
            video_open(mode, Profile::H264),
            ptr::null_mut(),
            0,
        )
    }
}

fn without_plan(mut decision: abi::Dispatch, provider: &Provider) -> Result<abi::Dispatch> {
    use streaming_security::Operation;
    decision.grants = Mediator::callbacks(
        provider.id(),
        ["inspect", "open", "settings", "device"]
            .into_iter()
            .map(|name| Operation {
                interface: Slot::VideoDraw.interface().into(),
                operation: name.into(),
                major: 1,
            }),
    )?;
    Ok(decision)
}

fn validate_plans(sandbox: bool) -> Result<()> {
    fn deny_native(slot: Slot, provider: &Provider) -> Result<abi::Dispatch> {
        without_plan(dispatch(slot, provider)?, provider)
    }
    fn deny_isolated(slot: Slot, provider: &Provider) -> Result<abi::Dispatch> {
        without_plan(isolated(slot, provider)?, provider)
    }
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let mut cc = Command::new("cc");
    #[cfg(target_os = "linux")]
    cc.arg("-fPIC");
    assert!(
        cc.current_dir(env!("CARGO_MANIFEST_DIR"))
            .args([
                "-std=c11",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-shared",
                "-I../client/include",
                "native/tests/effect_plan.c",
                "-o"
            ])
            .arg(dir.join(format!(
                "core.video-draw.check.{}",
                std::env::consts::DLL_EXTENSION
            )))
            .status()?
            .success()
    );
    let manifest = dir.join("video-draw.check.json");
    let mut binding = serde_json::json!({
        "contract":"video-draw/1", "id":"core.video-draw.check", "name":"Plan check",
        "effectPlan":true, "claims":["picture.effect"],
        "settings":[{"key":"test","kind":"integer","label":"Test","min":0,"max":6,"default":0}]
    });
    let slot = Slot::VideoDraw;
    for bad in [
        serde_json::json!({"picture.place": "stackable"}),
        serde_json::json!(["picture.view"]),
        serde_json::json!(["picture.effect", "picture.place"]),
    ] {
        let mut rejected = binding.clone();
        rejected["claims"] = bad;
        fs::write(&manifest, serde_json::to_vec(&rejected)?)?;
        assert!(slot.arranged(dir, &[]).is_err());
    }
    let open = |test: i32, approve: bool| -> Result<abi::Instance> {
        let mut selection = slot
            .arranged(dir, &[])?
            .plugins
            .pop()
            .ok_or("missing check binding")?;
        selection.config.insert("test".into(), test.into());
        let authorize: abi::Authorize = match (sandbox, approve) {
            (false, false) => deny_native,
            (true, false) => deny_isolated,
            (true, true) => isolated,
            (false, true) => dispatch,
        };
        // SAFETY: this isolated fixture or compiled SDK test table owns
        // its context; the application lends no device or image resources.
        unsafe {
            abi::Factory::prepare_with(slot, selection, Some(authorize))?.open_with_device(
                video_open(
                    Mode {
                        width: 8,
                        height: 8,
                        fps: 60,
                    },
                    Profile::H264,
                ),
                std::ptr::null_mut(),
                0,
            )
        }
    };
    binding["effectPlan"] = false.into();
    fs::write(&manifest, serde_json::to_vec(&binding)?)?;
    assert!(open(0, true).is_err(), "unmarked plan table was loaded");
    binding["effectPlan"] = true.into();
    fs::write(&manifest, serde_json::to_vec(&binding)?)?;
    assert!(
        open(0, false).is_err(),
        "device permission cannot authorize a plan"
    );
    for test in 1..=5 {
        let Err(error) = open(test, true) else {
            panic!("accepted invalid plan {test}")
        };
        assert!(
            error.to_string().contains("invalid GPU effect plan"),
            "{error}"
        );
    }
    if sandbox {
        // The fault case may only run after isolation itself has been verified.
        assert!(
            open(0, true)?
                .module()
                .external_owner::<super::Owner>()
                .is_some()
        );
        assert!(open(6, true).is_err());
    }
    assert_eq!(open(0, true)?.effect_plan().unwrap().scale, 1);
    eprintln!(
        "sandbox={sandbox}: rejected unmarked, conflicting, denied, malformed and failed plans; reopened cleanly"
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn trusted_effect_plan_validation() -> Result<()> {
    validate_plans(false)
}

#[test]
#[ignore = "requires SDK User isolation and a C compiler"]
fn isolated_effect_plan_validation() -> Result<()> {
    validate_plans(true)
}

#[test]
#[ignore = "requires SDK User isolation and a C compiler"]
fn isolated_effect_plan_cooperation() -> Result<()> {
    use crate::plugins::packaged::EFFECT;
    use streaming_sandbox::Supervision;

    const FINISH: &str = "core.video-draw.plan";
    const SCALE: &str = "core.video-draw.upscale";
    fn deny_scale<const SANDBOX: bool>(slot: Slot, provider: &Provider) -> Result<abi::Dispatch> {
        let grant = if SANDBOX {
            isolated(slot, provider)?
        } else {
            dispatch(slot, provider)?
        };
        if provider.id() == SCALE {
            without_plan(grant, provider)
        } else {
            Ok(grant)
        }
    }
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    Factories::<VideoDraw>::draw_stack(root)?;
    let mode = Mode {
        width: 128,
        height: 64,
        fps: 60,
    };
    let open = |factory: Factories<VideoDraw>| {
        factory.open(video_open(mode, Profile::H264), ptr::null_mut(), 0)
    };
    let result = |draws: &Plugins<VideoDraw>| {
        draws
            .effect_plan()
            .map(|(i, p)| (draws[i].module().id.clone(), p.scale, p.deband, p.dither))
    };
    for sandbox in [false, true] {
        let slot = Slot::VideoDraw;
        let group = slot.arranged(root, &[])?;
        assert_eq!(group.chain[EFFECT], [SCALE, FINISH]);
        assert!(group.plugins.iter().all(|s| s.next.is_empty()));
        let deny: abi::Authorize = if sandbox {
            deny_scale::<true>
        } else {
            deny_scale::<false>
        };
        // SAFETY: both fixtures were built from local example sources.
        let loaded = unsafe { abi::Factories::load_with(slot, group, Some(deny))? };
        let denied = open(Factories(loaded, PhantomData))?;
        assert_eq!(denied.running().count(), 1);
        assert_eq!(result(&denied), Some((FINISH.into(), 0, 8, 2)));
        drop(denied);

        let (factory, leases) = Factories::<VideoDraw>::plan_group(root, sandbox)?;
        let draws = open(factory)?;
        assert_eq!(draws.running().count(), 2);
        assert_eq!(leases.len(), 2);
        let setup = Factories::<VideoDraw>::take_draw_traffic();
        assert_eq!(setup.0 > 0, sandbox);
        for _ in 0..250 {
            assert_eq!(result(&draws), Some((SCALE.into(), 1, 8, 2)));
        }
        assert_eq!(Factories::<VideoDraw>::take_draw_traffic(), (0, 0, 0));
        let finish = draws.chain(EFFECT).nth(1).unwrap();
        let control = draws[finish].module().live.as_ref().unwrap();
        assert_eq!(
            control.apply("deband", &2.into(), Default::default())?,
            sandbox
        );
        // Reducing below the second provider's 4 must retain that contribution.
        assert_eq!(result(&draws), Some((SCALE.into(), 1, 4, 2)));
        let changed = Factories::<VideoDraw>::take_draw_traffic();
        assert_eq!(changed.0, usize::from(sandbox));
        leases[SCALE].revoke();
        assert_eq!(result(&draws), Some((FINISH.into(), 0, 2, 2)));
        assert!(control.editable());
        leases[FINISH].revoke();
        assert_eq!(result(&draws), None);
        assert!(!control.editable());
        assert_eq!(Factories::<VideoDraw>::take_draw_traffic(), (0, 0, 0));
        eprintln!(
            "sandbox={sandbox} two independent plans: 250 reads without IPC, live change {changed:?}, denied and revoked contributors excluded"
        );
        drop(draws);

        let (factory, _) = Factories::<VideoDraw>::plan_group(root, sandbox)?;
        let draws = open(factory)?;
        assert_eq!(result(&draws), Some((SCALE.into(), 1, 8, 2)));
        if sandbox {
            let channel = |pos| {
                let i = draws.chain(EFFECT).nth(pos).unwrap();
                &draws[i]
                    .module()
                    .external_owner::<super::Owner>()
                    .unwrap()
                    ._channel
            };
            assert!(!std::sync::Arc::ptr_eq(channel(0), channel(1)));
            let busy = channel(1).process.lock().unwrap();
            channel(1).activation.stop();
            assert_eq!(result(&draws), Some((SCALE.into(), 1, 4, 0)));
            drop(busy);
        }
    }
    Ok(())
}

#[test]
#[ignore = "run serially, rotates the SDK User activation and requires a C compiler"]
fn isolated_effect_plan_cross_session() -> Result<()> {
    use streaming_sandbox::Supervision;
    let root = tempfile::tempdir()?;
    Factories::<VideoDraw>::draw_package(root.path(), "plan")?;
    let launch = || -> Result<Plugins<VideoDraw>> {
        let (factory, _) = Factories::<VideoDraw>::plan_fixture(root.path(), true)?;
        let mode = Mode {
            width: 128,
            height: 64,
            fps: 60,
        };
        factory.open(video_open(mode, Profile::H264), ptr::null_mut(), 0)
    };
    let previous = launch()?;
    assert_eq!(previous.effect_plan().unwrap().1.deband, 8);
    let control = previous[0].module().live.as_ref().unwrap();
    // A session boundary must invalidate the cached answer even though
    // drawing a picture never sends another request to the worker.
    authority::rotate();
    assert!(previous.effect_plan().is_none());
    assert!(previous[0].effect_plan().is_none());
    Factories::<VideoDraw>::take_draw_traffic();
    assert!(!matches!(
        control.apply("deband", &0.into(), Default::default()),
        Ok(true)
    ));
    assert_eq!(Factories::<VideoDraw>::take_draw_traffic(), (0, 0, 0));

    let current = launch()?;
    assert_eq!(current.effect_plan().unwrap().1.deband, 8);
    assert!(previous.effect_plan().is_none());
    // The supervisor can invalidate a worker before a live control
    // request completes. This check cannot wait on the worker mutex.
    let owner = current[0]
        .module()
        .external_owner::<super::Owner>()
        .unwrap();
    let in_flight = owner._channel.process.lock().unwrap();
    assert!(current.effect_plan().is_some());
    owner._channel.activation.stop();
    assert!(current.effect_plan().is_none());
    assert!(current[0].effect_plan().is_none());
    drop(in_flight);
    Factories::<VideoDraw>::take_draw_traffic();
    let stopped = current[0].module().live.as_ref().unwrap();
    assert!(!matches!(
        stopped.apply("deband", &0.into(), Default::default()),
        Ok(true)
    ));
    assert_eq!(Factories::<VideoDraw>::take_draw_traffic(), (0, 0, 0));
    // Retain the stale owner while reopening the same exact binary.
    let replacement = launch()?;
    assert_eq!(replacement.effect_plan().unwrap().1.deband, 8);
    assert!(current.effect_plan().is_none());
    let replacement_owner = replacement[0]
        .module()
        .external_owner::<super::Owner>()
        .unwrap();
    drop(replacement_owner._channel.process.lock().unwrap().take());
    assert!(replacement.effect_plan().is_none());
    assert_eq!(launch()?.effect_plan().unwrap().1.deband, 8);
    Ok(())
}
