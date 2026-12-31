//! Player diagnostics for the same stack used by plugin-only applications.
use crate::{control::Result, plugins::packaged::Arranged};
use std::ffi::c_void;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
use streaming_client_plugins::pacing::{PacingAdjustment, PacingAdjustments};
use streaming_client_plugins::pacing::{PacingBroker, PacingPlugin as Stack};

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
unsafe extern "C" {
    #[cfg(not(target_os = "macos"))]
    fn streaming_pacing_broker_load(path: *const c_void) -> *mut c_void;
    fn streaming_pacing_broker_load_external(path: *const c_void) -> *mut c_void;
    fn streaming_pacing_broker_symbol(
        handle: *mut c_void,
        name: *const std::ffi::c_char,
    ) -> *mut c_void;
    fn streaming_pacing_broker_unload(handle: *mut c_void);
    fn streaming_pacing_adjustment(
        path: *const c_void,
        id: *const std::ffi::c_char,
        version: *const std::ffi::c_char,
        settings: *const streaming_client_plugins::native::KeyValue,
        declarations: *const u8,
        length: usize,
        clock: unsafe extern "C" fn() -> u64,
        out: *mut PacingAdjustment,
    ) -> i32;
    fn streaming_pacing_broker_bind(
        handle: *mut c_void,
        declarations: *const u8,
        length: usize,
        clock: unsafe extern "C" fn() -> u64,
    ) -> i32;
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
extern "C" fn epoch() -> u64 {
    crate::plugins::authority::generation()
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
static ADJUSTMENTS: PacingAdjustments = PacingAdjustments {
    resolve: streaming_pacing_adjustment,
    bind: streaming_pacing_broker_bind,
    clock: super::ml_frame_clock,
    epoch,
};

#[cfg(any(windows, target_os = "linux"))]
static BROKER: PacingBroker = PacingBroker {
    load: streaming_pacing_broker_load,
    symbol: streaming_pacing_broker_symbol,
    unload: streaming_pacing_broker_unload,
};

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
static EXTERNAL_BROKER: PacingBroker = PacingBroker {
    load: streaming_pacing_broker_load_external,
    symbol: streaming_pacing_broker_symbol,
    unload: streaming_pacing_broker_unload,
};

pub(crate) fn preflight(args: &[&str]) -> Result<bool> {
    let proposals = match args {
        ["plugins", "check-pacing"] => false,
        ["plugins", "check-pacing", "--require-timing-proposals"] => true,
        _ => return Ok(false),
    };
    let selection = crate::plugins::manager()
        .preferences()
        .arrange(crate::plugins::packaged::Slot::Pacing)?;
    let pacing = PacingPlugin::load_layers(&selection, false)?;
    if proposals && !pacing.0.supports_proposals() {
        return Err("packaged FSR repair requires a pacing provider with timing proposals".into());
    }
    Ok(true)
}

pub(super) struct PacingPlugin(Stack);

impl PacingPlugin {
    pub fn load(selection: &Arranged) -> Result<Self> {
        Self::load_layers(selection, true)
    }

    fn load_layers(selection: &Arranged, playback: bool) -> Result<Self> {
        use crate::plugins::{authority, packaged::Slot};
        // Check every layer before any libraries or API dependencies open.
        // A linked callback cannot authorize an accompanying package.
        let mut live_authority = None;
        let slot = Slot::Pacing;
        for layer in &selection.plugins {
            #[cfg(target_os = "macos")]
            if !layer.provider.is_linked() {
                let sealed = layer
                    .provider
                    .path()
                    .extension()
                    .is_some_and(|e| e == "media");
                if !sealed && authority::isolated() {
                    return Err("pacing isolation requires a sealed Apple .media package".into());
                }
                if sealed && !authority::isolated() {
                    return Err("Apple pacing packages require App Sandbox isolation".into());
                }
            }
            let grants = authority::callbacks(slot, &layer.provider)?;
            if (playback && !grants.allows(slot.interface(), 1, "open"))
                || (!layer.config.is_empty() && !grants.allows(slot.interface(), 1, "settings"))
            {
                return Err("pacing provider not authorized".into());
            }
            if selection.plugins.len() == 1 {
                live_authority = Some(grants);
            }
        }
        let linked = matches!(selection.plugins.as_slice(), [one] if one.provider.is_linked());
        let (broker, adjustments) = if authority::native_packages() || linked {
            (None, None)
        } else {
            #[cfg(any(windows, target_os = "linux"))]
            {
                let broker = match selection.plugins.last() {
                    Some(base) if base.provider.id() == "core.vrr" => &BROKER,
                    Some(base) if base.provider.id().starts_with("core.vrr.") => &EXTERNAL_BROKER,
                    _ => return Err("no SDK worker for this video-pacing/1 selection".into()),
                };
                let bindings =
                    selection.plugins.len() > 1 || std::ptr::eq(broker, &EXTERNAL_BROKER);
                (Some(broker), bindings.then_some(&ADJUSTMENTS))
            }
            #[cfg(target_os = "macos")]
            {
                // Each .media carries its own signed clock or adjustment.
                (Some(&EXTERNAL_BROKER), Some(&ADJUSTMENTS))
            }
            #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
            return Err("no isolated pacing backend for this platform".into());
        };
        // SAFETY: The trusted resolver supplies the slot. In isolated mode
        // only the built-in broker supplies provider callbacks.
        // The presenter closes its policy and joins the HUD worker before drop.
        let stack = unsafe { Stack::load_adjusted(selection, broker, adjustments)? };
        eprintln!(
            "[pacing] loaded {} (video-pacing/1), timing proposals {}",
            stack.running().join(" with "),
            stack.supports_proposals()
        );
        if playback && let Some(live) = stack.live() {
            live.bind_authority(
                live_authority.ok_or("missing live pacing grant")?,
                crate::plugins::packaged::Slot::Pacing,
                false,
            )?;
            crate::viewer::fields::register(live);
        }
        Ok(Self(stack))
    }

    pub fn check(&mut self, reason: &str) {
        self.0.check(reason);
    }
    pub fn table(&self) -> *const c_void {
        self.0.table()
    }
    #[cfg(sdl_presenter)]
    pub fn stack(&self) -> *mut c_void {
        self.0.stack()
    }
    #[cfg(all(test, target_os = "linux", target_pointer_width = "64"))]
    pub fn planner(&self) -> *const std::ffi::c_char {
        self.0.planner()
    }
}

#[cfg(all(test, any(windows, target_os = "linux"), target_pointer_width = "64"))]
#[path = "isolated_pacing.rs"]
mod isolated_pacing;

#[cfg(all(
    test,
    any(windows, target_os = "linux", target_os = "macos"),
    target_pointer_width = "64"
))]
mod tests {
    use super::*;
    use crate::plugins::packaged::Slot;
    #[cfg(target_os = "linux")]
    use std::{fs, path::Path, process::Command, ptr};

    type Open = extern "C" fn(i32, i32, i32, i32, i32, i32, *const i32) -> *mut c_void;
    type Plan = extern "C" fn(*mut c_void, *const c_void, u64, u64, *mut i32) -> u64;
    type Close = extern "C" fn(*mut c_void);

    /// Open a session and plan one picture at 100 µs, as a presenter does.
    #[cfg(target_os = "linux")]
    fn target(plugin: &mut PacingPlugin) -> u64 {
        let table: *const *const c_void = plugin.table().cast();
        // SAFETY: StreamingPacingV1 is one header word, then these four in order.
        unsafe {
            let open: Open = std::mem::transmute(*table.add(1));
            let close: Close = std::mem::transmute(*table.add(2));
            let plan: Plan = std::mem::transmute(*table.add(4));
            let policy = open(60, 60, 1, 1, 1, 0, ptr::null());
            assert!(!policy.is_null());
            plugin.check("");
            let target = plan(policy, ptr::null(), 90, 100, &mut 0);
            close(policy);
            target
        }
    }

    use streaming_client_plugins::pacing::PacingDetail;

    fn replay_timestamp(
        enabled: bool,
        sandbox: bool,
        live: bool,
    ) -> Result<(Vec<u64>, Vec<PacingDetail>)> {
        #[cfg(target_os = "macos")]
        return crate::plugins::authority::test_in_worker(|| {
            let _scope = crate::plugins::authority::playback(false, false)?;
            replay_with_display(enabled, sandbox, live, |_| Ok(()))
        });
        #[cfg(not(target_os = "macos"))]
        replay_with_display(enabled, sandbox, live, |_| Ok(()))
    }

    fn replay_with_display(
        enabled: bool,
        sandbox: bool,
        live: bool,
        mut update: impl FnMut(u32) -> Result<()>,
    ) -> Result<(Vec<u64>, Vec<PacingDetail>)> {
        use streaming_client_plugins::native::FrameMeta;
        const ID: &str = "core.vrr.xanderfrangos.timestamp";
        type Prepared = extern "C" fn(*mut c_void, u64, u64);
        type Commit = extern "C" fn(*mut c_void, u64, u64, i32, i32, u64);
        type Snapshot = extern "C" fn(*mut c_void, u64, *mut u64, *mut u8, usize);
        let root = std::path::PathBuf::from(
            std::env::var_os("STREAMING_TEST_PACING_DIR")
                .ok_or("set STREAMING_TEST_PACING_DIR to the staged core-plugins directory")?,
        )
        .canonicalize()?;

        let mut selection = Slot::Pacing.arranged(&root, &[("video-pacing", ID)])?;
        assert_eq!(selection.plugins.len(), 1);
        assert_eq!(selection.plugins[0].provider.id(), ID);
        selection.plugins[0]
            .config
            .insert("pacing".into(), enabled.into());
        // SAFETY: the legacy regression always forces the isolated broker.
        // Native execution is only used by the explicit trusted fixture below.
        let broker = sandbox.then_some(&EXTERNAL_BROKER);
        let stack = unsafe { Stack::load_with_broker(&selection, broker)? };
        // Only the non-Windows API exposes a playout library path.
        #[cfg(target_os = "linux")]
        if sandbox {
            assert!(stack.planner().is_null());
        }
        assert_eq!(stack.running(), [ID]);
        let table: *const *const c_void = stack.table().cast();
        // SAFETY: the validated 64-bit StreamingPacingV1 table begins with an 8-byte
        // header. Its mandatory methods are in client/include/pacing_provider.h.
        let (open, close, plan, prepared, commit, snapshot) = unsafe {
            (
                std::mem::transmute::<*const c_void, Open>(*table.add(1)),
                std::mem::transmute::<*const c_void, Close>(*table.add(2)),
                std::mem::transmute::<*const c_void, Plan>(*table.add(4)),
                std::mem::transmute::<*const c_void, Prepared>(*table.add(5)),
                std::mem::transmute::<*const c_void, Commit>(*table.add(6)),
                std::mem::transmute::<*const c_void, Snapshot>(*table.add(12)),
            )
        };
        let mut observations = Vec::new();
        type Detail = extern "C" fn(*mut c_void, *mut PacingDetail) -> i32;
        type Setting = extern "C" fn(*mut c_void, *const i8, *const i8) -> i32;
        let callbacks = if live {
            // SAFETY: the SDK stack is a complete local table. Entries 27
            // and 28 are the optional, validated 64-bit viewer tails.
            unsafe {
                assert!(!(*table.add(27)).is_null() && !(*table.add(28)).is_null());
                Some((
                    std::mem::transmute::<*const c_void, Detail>(*table.add(27)),
                    std::mem::transmute::<*const c_void, Setting>(*table.add(28)),
                ))
            }
        } else {
            None
        };
        let settings = [1, 600, 9950, 120, 500, 1];
        let policy = open(60, 120, 1, 0, 0, 32, settings.as_ptr());
        assert!(!policy.is_null());
        let mut deadlines = Vec::new();
        let mut now = 0;
        for i in 1..=200u32 {
            update(i)?;
            now = 5_000_000 + u64::from(i) * 1_000_000 / 60 + u64::from(i % 5) * 500;
            let meta = FrameMeta {
                tags: [i, 1500 * i, 1, 0],
                receive_us: now - 3000,
                reassembled_us: now - 2500,
                decode_submit_us: now - 2000,
                modeled_lead_us: 4000,
                ..Default::default()
            };
            let mut latch = 0;
            let due = plan(
                policy,
                std::ptr::from_ref(&meta).cast(),
                now,
                now,
                &mut latch,
            );
            prepared(policy, now, now + 300);
            commit(policy, i.into(), now + 1000, 1, latch, due);
            deadlines.push(due);
            if let Some((detail, setting)) = callbacks {
                let mut sample = PacingDetail::default();
                if detail(policy, &mut sample) == 1 {
                    assert!(sample.valid());
                    assert_eq!(sample.id, u64::from(i) - u64::from(sandbox));
                    assert_eq!(sample.rtp, sample.id as u32 * 1500);
                    assert_eq!((sample.drawing_us, sample.queue_us), (300, 700));
                    assert_eq!(sample.flags & 1 != 0, !(76..=125).contains(&sample.id));
                    observations.push(sample);
                }
                if i == 75 || i == 125 {
                    let peer = stack.live().expect("liveSettings required");
                    if i == 75 {
                        crate::viewer::fields::register(peer);
                    }
                    let desired = serde_json::Value::Bool(i == 125);
                    assert!(
                        peer.apply("undeclared", &desired, Default::default())
                            .is_err()
                    );
                    assert!(!peer.apply("pacing", &desired, Default::default())?);
                    let (key, value) = crate::viewer::fields::pacing_update().unwrap();
                    let (key, value) =
                        (std::ffi::CString::new(key)?, std::ffi::CString::new(value)?);
                    assert_eq!(
                        setting(policy, key.as_ptr().cast(), value.as_ptr().cast()),
                        1
                    );
                }
            }
        }
        let mut text = [0u8; 1024];
        // StreamingPolicyStats has sixteen uint64_t counters and two uint32_t flags.
        let mut stats = [0u64; 17];
        snapshot(
            policy,
            now + 1500,
            stats.as_mut_ptr(),
            text.as_mut_ptr(),
            text.len(),
        );
        close(policy);
        let line = std::ffi::CStr::from_bytes_until_nul(&text)?.to_str()?;
        eprintln!(
            "Timestamp Pacing sandbox={sandbox} enabled={enabled} snapshot={}",
            line.trim()
        );
        assert_eq!(line.starts_with("Timestamp pacing:"), enabled);
        Ok((deadlines, observations))
    }

    // A private X server fixture controls only its own root properties.
    // After each requested transition it writes the applied value to stdin.
    // The provider consumes them through its original XCB reader.
    #[cfg(all(pacing_display_view, sdl_presenter))]
    #[test]
    #[ignore = "requires an isolated X11 fixture and Timestamp Pacing with timing details"]
    fn timestamp_pacing_observes_display_changes() -> Result<()> {
        let video = sdl2::init()?.video()?;
        assert_eq!(video.current_video_driver(), "x11");
        let enabled = std::env::var("STREAMING_TEST_GAMESCOPE")? == "1";
        let (_, samples) = replay_with_display(true, true, true, |i| {
            if matches!(i, 1 | 41 | 131) {
                let flag = u32::from(i != 41);
                eprintln!("SET VRR {flag}");
                let mut ack = String::new();
                std::io::stdin().read_line(&mut ack)?;
                assert_eq!(ack.trim(), flag.to_string());
            }
            Ok(())
        })?;
        assert_eq!(samples.len(), 199);
        for id in [40, 74, 198] {
            let vrr = samples[id - 1].flags & 4 != 0;
            eprintln!("Frame {id} VRR {vrr}");
            assert_eq!(vrr, enabled && id != 74);
        }
        Ok(())
    }

    // Optional integration test. STREAMING_TEST_PACING_DIR contains the real plugin,
    // its video-pacing binding, and optionally the stock binding. The worker
    // supplies its own bundled core.vrr, never code from that second package.
    #[test]
    #[ignore = "requires a packaged Timestamp Pacing provider and SDK User isolation"]
    fn timestamp_pacing_runs_in_a_separate_worker() -> Result<()> {
        let on = replay_timestamp(true, true, false)?.0;
        let off = replay_timestamp(false, true, false)?.0;
        let changed = on.iter().zip(&off).filter(|(a, b)| a != b).count();
        eprintln!("Timestamp Pacing changed {changed}/{} deadlines", on.len());
        assert!(changed > 10);
        assert!(on.iter().all(|&v| v > 0));
        Ok(())
    }

    #[test]
    #[ignore = "requires a packaged current or legacy Timestamp Pacing provider and SDK User isolation"]
    fn timestamp_pacing_isolated_live_and_detail() -> Result<()> {
        let (deadlines, samples) = replay_timestamp(true, true, true)?;
        assert_eq!((deadlines.len(), samples.len()), (200, 199));
        assert_eq!(samples.iter().filter(|s| s.flags & 1 == 0).count(), 50);
        eprintln!("199 timing observations with 50 disabled frames and live resumption");
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires a packaged Timestamp Pacing provider and SDK User isolation"]
    fn timestamp_pacing_selects_draw_budget_by_profile() -> Result<()> {
        use crate::plugins::sdk_worker::with_pacing_profile;
        for (name, budget) in [
            ("hevc", 1500),
            ("hevc10-hdr", 2500),
            ("av1-444", 2500),
            ("pyrowave", 2500),
            ("h264", 1500),
        ] {
            let profile = crate::video::Profile::parse(name).unwrap();
            let (_, samples) = with_pacing_profile(profile, || replay_timestamp(true, true, true))?;
            let lead = samples.first().ok_or("no timing sample")?.lead_us;
            eprintln!("Initial drawing lead for {name} was {lead} us");
            assert_eq!(lead, budget);
        }
        Ok(())
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    #[ignore = "explicitly trusted test package with detail and liveSettings, stock core.vrr next to test executable and SDK isolation"]
    fn timestamp_pacing_live_matches_trusted() -> Result<()> {
        let (native, mut expected) = replay_timestamp(true, false, true)?;
        let (isolated, actual) = replay_timestamp(true, true, true)?;
        assert_eq!(native, isolated);
        assert_eq!((expected.len(), actual.len()), (200, 199));
        expected.pop(); // Commit N travels with Plan N+1. No added RPC.
        assert_eq!(actual, expected);
        eprintln!(
            "Timestamp Pacing: 200 deadlines, 199 observations match including off/on, 700us queue and 300us drawing"
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_installed_add_on_runs_in_front_of_core_vrr_with_its_settings() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let (root, source) = (tmp.path(), Path::new(env!("CARGO_MANIFEST_DIR")));
        let build = |file: &str, id: &str| {
            assert!(
                Command::new("cc")
                    .current_dir(source)
                    .args([
                        "-std=c11",
                        "-fPIC",
                        "-Wall",
                        "-Wextra",
                        "-Werror",
                        "-shared",
                        "-Inative",
                        "-I../client/include",
                        file,
                        "-o"
                    ])
                    .arg(root.join(format!("{id}.so")))
                    .status()
                    .unwrap()
                    .success()
            );
        };
        fs::copy(
            source.join("../modules/client/core-vrr/video-pacing.json"),
            root.join("video-pacing.json"),
        )?;
        build("native/tests/pacing_behind.c", "core.vrr");
        let load = || PacingPlugin::load(&Slot::Pacing.arranged(root, &[])?);
        let mut alone = load()?;
        assert_eq!(
            (target(&mut alone), alone.0.running()),
            (105, vec!["core.vrr"])
        );
        assert!(
            load().is_err(),
            "another stack would replace the loaded policy"
        );
        drop(alone);

        fs::copy(
            source.join("../client/examples/pacing/video-pacing.cushion.json"),
            root.join("video-pacing.cushion.json"),
        )?;
        build("../client/examples/pacing/cushion.c", "core.vrr.cushion");
        // The stock binding is exclusive. A second plugin cannot wrap it
        // until the distributor explicitly marks the owner as stackable.
        assert_eq!(load()?.0.running(), ["core.vrr"]);
        let binding = root.join("video-pacing.json");
        let mut opt_in: serde_json::Value = serde_json::from_slice(&fs::read(&binding)?)?;
        opt_in["claims"]["video-pacing"] = "stackable".into();
        fs::write(binding, opt_in.to_string())?;
        let mut both = load()?;
        assert_eq!(
            (target(&mut both), both.0.running()),
            (1105, vec!["core.vrr.cushion", "core.vrr"])
        );
        let planner = both.planner();
        assert!(!planner.is_null() && both.0.supports_proposals());
        assert_eq!(
            unsafe { std::ffi::CStr::from_ptr(planner) }.to_bytes(),
            root.join("core.vrr.cushion.so")
                .as_os_str()
                .as_encoded_bytes()
        );
        drop(both);

        // A broken add-on leaves core.vrr alone in charge.
        fs::write(root.join("core.vrr.cushion.so"), "not a library")?;
        let mut left = load()?;
        assert_eq!(
            (target(&mut left), left.0.running()),
            (105, vec!["core.vrr"])
        );
        Ok(())
    }
}
