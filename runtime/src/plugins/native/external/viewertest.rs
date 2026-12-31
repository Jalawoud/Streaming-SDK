//! Same compiled packages, application-approved callbacks and real frame
//! buffers under both execution modes. Fake hardware and launcher decisions.
use super::super::*;
use crate::{
    control::Cancellation,
    desktop::provider::{FocusedEvent, InputReport},
    viewer::{Scope, Viewer},
};
use hooks::{Arrival, Event};
use sdl2::keyboard::Scancode;
#[cfg(not(windows))]
use std::process::Command;
use std::{fs, sync::Arc};
use streaming_client_plugins::{
    Manager, Paths, client_protocol::Protocol, native::extra::AudioMetrics, pacing::PacingDetail,
};
mod audio;
mod bridge;
mod grants;
mod picture;
mod surface;

fn open<R>(manager: &Manager, slot: Slot, id: &str, sandbox: bool) -> Result<Instance<R>> {
    let mut selected = manager
        .preferences()
        .arrange(slot)?
        .plugins
        .into_iter()
        .find(|s| s.provider.id() == id)
        .ok_or_else(|| format!("missing {id}"))?;
    if slot == Slot::SessionHooks {
        selected.provider.private_hook = Protocol::select(&mut manager.preferences())?
            .share(id)
            .plan
            .private_viewer();
    }
    let auth: abi::Authorize = if sandbox { isolated } else { dispatch };
    // SAFETY: local SDK examples. Force broker tables in the isolated run.
    let f = unsafe { abi::Factory::prepare_with(slot, selected, Some(auth))? };
    assert_eq!(super::image_digest(f.module()).is_some(), sandbox);
    Factory::<R>(f, PhantomData).open(Open {
        width: 64,
        height: 16,
        fps: 60,
        format: 1,
        ..Default::default()
    })
}

struct Hook {
    active: Instance<Stream>,
    scope: Scope,
    ticket: u64,
    stop: Arc<Cancellation>,
}
impl Hook {
    fn open(manager: &Arc<Manager>, state: &Arc<Viewer>, id: &str, isolated: bool) -> Result<Self> {
        let mut hook = Self::connect(manager, state, id, isolated)?;
        hook.scope.fixture(manager.clone());
        Ok(hook)
    }

    fn connect(
        manager: &Arc<Manager>,
        state: &Arc<Viewer>,
        id: &str,
        isolated: bool,
    ) -> Result<Self> {
        let share = Protocol::select(&mut manager.preferences())?.share(id);
        assert!(!share.plan.viewer.is_empty());
        let mut active = open::<Stream>(manager, Slot::SessionHooks, id, isolated)?;
        let stop = Arc::new(Cancellation::default());
        let scope = active
            .viewer_scope(state.clone(), &share.plan)
            .until(stop.clone());
        active.connected(b"{}");
        Ok(Self {
            active,
            scope,
            ticket: 0,
            stop,
        })
    }

    fn poll(&mut self, now: u64, expected: &str) -> usize {
        let (tx, _rx) = std::sync::mpsc::sync_channel(2);
        let mut observed = false;
        let mut bytes_returned = 0;
        self.active.poll(
            now,
            &mut [0; 2048],
            &tx,
            |_, _| panic!("unexpected message"),
            |_| panic!("unexpected connected call"),
            |tag, bytes| {
                observed = true;
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(bytes).unwrap()["op"],
                    expected
                );
                let reply = self.scope.request(&self.stop, tag, bytes)?;
                bytes_returned = reply.as_ref().map_or(0, Vec::len);
                Ok(reply)
            },
        );
        assert!(observed);
        bytes_returned
    }

    fn step(&mut self, now: u64, expected: &str, answer: bool) {
        self.poll(now, expected);
        if self.scope.waiting() {
            self.ticket += 1;
            self.scope.answer(&format!(
                "{} {}",
                self.ticket,
                if answer { "allow" } else { "deny" }
            ));
            let done = self
                .scope
                .complete(&self.stop)
                .or_else(|| {
                    self.scope.answer(&format!("{} applied", self.ticket));
                    self.scope.complete(&self.stop)
                })
                .expect("completion");
            assert_eq!(done.1.is_some(), answer);
            self.active.result(
                done.0,
                done.1.is_some(),
                done.1.as_deref().unwrap_or_default(),
            );
        }
    }
}

fn arrival(frame: u32) -> Event {
    Event::Arrival(
        Arrival {
            frame,
            rtt_ms: 7,
            bytes: 100,
            first_us: 3,
            assembled_us: 5,
            rtp: 90,
            idr: 1,
            variance_ms: 0,
        },
        vec![],
    )
}

// Optional control-plane microbenchmark. Include both the proposal and the
// result callbacks with their actual broker exchanges, measured separately
// from collecting six video and five audio records per synthetic 50 ms poll.
fn snapshot_cost(graph: &mut Hook, state: &Viewer, sandbox: bool) {
    use std::time::Instant;
    let history = state.history_bytes();
    let mut baseline = Vec::new();
    for frame in 1..=544 {
        let start = Instant::now();
        graph.active.dispatch(arrival(frame));
        let cost = start.elapsed().as_nanos();
        if frame > 32 {
            baseline.push(cost);
        }
    }
    baseline.sort_unstable();
    let n = baseline.len();
    eprintln!(
        "viewer baseline isolated={sandbox} n={n} history_bytes={history} arrival_ns_p50={} p95={} p99={}",
        baseline[n / 2],
        baseline[n * 95 / 100],
        baseline[n * 99 / 100]
    );
    for details in [false, true] {
        let mut requests = Vec::new();
        let mut producer = Vec::new();
        let mut bytes = 0;
        for tick in 1..=544u32 {
            let start = Instant::now();
            if details {
                for index in 0..6u32 {
                    let frame = tick * 6 + index;
                    state.pacing(PacingDetail {
                        id: frame.into(),
                        rtp: frame * 750,
                        submitted_us: 1_000_000 + u64::from(frame) * 8333,
                        queue_us: 2500,
                        drawing_us: 300,
                        correction_us: -450,
                        buffer_us: 5000,
                        ..Default::default()
                    });
                }
                for index in 0..5 {
                    state.audio(AudioMetrics {
                        sequence: tick * 5 + index,
                        request_us: 10_000,
                        buffered_us: 75_000,
                        target_us: 80_000,
                        interval_us: 10_000,
                        ..Default::default()
                    });
                }
            }
            let elapsed = start.elapsed().as_nanos();
            let start = Instant::now();
            let length = graph.poll(u64::from(tick) * 50_000, "snapshot");
            let cost = start.elapsed().as_nanos();
            assert!(length > 0 && (length > 1000) == details);
            if tick > 32 {
                requests.push(cost);
                producer.push(elapsed);
                bytes += length;
            }
        }
        producer.sort_unstable();
        requests.sort_unstable();
        assert_eq!(history, state.history_bytes());
        let n = requests.len();
        eprintln!(
            "viewer bench isolated={sandbox} details={details} n={n} mean_reply_bytes={} collect_ns_p50={} poll_result_ns_p50={} p95={} p99={}",
            bytes / n,
            producer[n / 2],
            requests[n / 2],
            requests[n * 95 / 100],
            requests[n * 99 / 100]
        );
    }
}

fn command(keys: &mut Instance<Desktop>, code: Scancode) {
    for down in [true, false] {
        assert_eq!(
            keys.map(
                &FocusedEvent::shortcut(code, down, 64, 16),
                &mut [InputReport::default(); 4]
            ),
            0
        );
    }
}

fn frame(filter: &mut Instance<VideoFilter>) -> Result<Vec<u8>> {
    let mut bytes = vec![16; 64 * 16 * 3 / 2];
    filter.filter(&mut bytes, &FrameMeta::default())?;
    Ok(bytes)
}

// Drop the actual worker transport while the user reviews a pending change.
// The other process and the approved worker in the next run stay independent.
fn retired_review(manager: &Arc<Manager>, state: &Arc<Viewer>) -> Result<()> {
    use streaming_sandbox::Supervision;
    for retire in ["target", "caller", "neither"] {
        let filter =
            open::<VideoFilter>(manager, Slot::VideoFilter, "core.video-filter.meter", true)?;
        let mut keys =
            open::<Desktop>(manager, Slot::Desktop, "core.desktop-input.controls", true)?;
        let mut menu = Hook::open(manager, state, "core.session-hooks.controls", true)?;
        menu.step(1000, "snapshot", true);
        command(&mut keys, Scancode::F11);
        menu.poll(2000, "set");
        assert!(menu.scope.waiting());
        if retire != "neither" {
            let module = if retire == "target" {
                filter.module()
            } else {
                menu.active.module()
            };
            let owner = module.external_owner::<super::Owner>().unwrap();
            drop(owner._channel.process.lock().unwrap().take());
            assert!(!owner._channel.activation.active());
            assert_eq!(menu.active.active(), retire == "target");
            assert_eq!(
                filter.module().live.as_ref().unwrap().editable(),
                retire == "caller"
            );
        }
        menu.scope.answer("2 allow");
        let (_, result) = menu.scope.complete(&menu.stop).expect("review completion");
        assert_eq!(result.is_some(), retire == "neither");
        let selected = manager.preferences().arrange(Slot::VideoFilter)?;
        let after = &selected.plugins[0].config["brightness"];
        assert_eq!(after, if retire == "neither" { 205 } else { 112 });
        eprintln!("late approval retired={retire} saved brightness={after}");
    }
    Ok(())
}

fn packages(root: &Path, names: [(&str, bool); 2]) -> Result<(tempfile::TempDir, Arc<Manager>)> {
    let tmp = tempfile::tempdir()?;
    let package = tmp.path().join("core-plugins");
    fs::create_dir(&package)?;
    for (name, selected) in names {
        if !selected {
            continue;
        }
        for file in fs::read_dir(root.join(name).join("core-plugins"))? {
            let file = file?;
            fs::copy(file.path(), package.join(file.file_name()))?;
        }
    }
    let paths = Paths {
        private_data: Some(tmp.path().into()),
        bundled_plugins: Some(package),
    };
    let manager = Arc::new(Manager::new("test.viewer", "1.0.0", paths)?);
    Ok((tmp, manager))
}

fn run(root: &Path, sandbox: bool, controls: bool, meter: bool) -> Result<()> {
    let (_tmp, manager) = packages(root, [("controls", controls), ("meter", meter)])?;
    let state = Arc::new(Viewer::default());
    let mut filter = meter
        .then(|| {
            open::<VideoFilter>(
                &manager,
                Slot::VideoFilter,
                "core.video-filter.meter",
                sandbox,
            )
        })
        .transpose()?;
    let mut keys = controls
        .then(|| {
            open::<Desktop>(
                &manager,
                Slot::Desktop,
                "core.desktop-input.controls",
                sandbox,
            )
        })
        .transpose()?;
    let mut menu = controls
        .then(|| Hook::open(&manager, &state, "core.session-hooks.controls", sandbox))
        .transpose()?;
    let mut observer = meter
        .then(|| Hook::open(&manager, &state, "core.session-hooks.meter", sandbox))
        .transpose()?;
    if let (Some(keys), Some(menu)) = (&mut keys, &mut menu) {
        menu.step(100, "snapshot", true);
        command(keys, Scancode::F8);
        menu.step(200, "visibility", true);
    } else {
        state.toggle();
    }
    assert!(state.visible());
    if let (Some(graphs), Some(picture)) = (&mut observer, &mut filter) {
        graphs.active.dispatch(arrival(1));
        graphs.step(1000, "snapshot", true);
        let base = frame(picture)?;
        assert_eq!(&base[..8], &[205, 205, 205, 205, 205, 205, 205, 16]);
        assert_eq!(base[4 * 64], 16);
        assert_eq!(base[8 * 64], 16);
        state.pacing(PacingDetail {
            id: 12,
            submitted_us: 10000,
            buffer_us: 5000,
            correction_us: -100,
            ..Default::default()
        });
        state.audio(AudioMetrics {
            sequence: 9,
            request_us: 5000,
            buffered_us: 11000,
            ..Default::default()
        });
        graphs.step(2000, "snapshot", true);
        let detailed = frame(picture)?;
        assert_eq!((detailed[4 * 64 + 4], detailed[4 * 64 + 5]), (205, 16));
        assert_eq!((detailed[8 * 64 + 10], detailed[8 * 64 + 11]), (205, 16));
        state.toggle();
        graphs.step(3000, "snapshot", true);
        assert_eq!(frame(picture)?, vec![16; 64 * 16 * 3 / 2]);
        state.toggle();
        graphs.step(4000, "snapshot", true);
        assert_eq!(frame(picture)?, detailed);
        if let (Some(keys), Some(menu)) = (&mut keys, &mut menu) {
            menu.scope.check_field_token_is_scoped();
            command(keys, Scancode::F11);
            menu.step(5000, "set", true);
            assert_eq!(frame(picture)?[0], 112);
            let fresh = manager.preferences().arrange(Slot::VideoFilter)?;
            assert_eq!(fresh.plugins[0].config["brightness"], 112);
            if !sandbox {
                // A native callback waits for its owning context. The saved
                // edit survives but the cancelled hook cannot deliver it.
                let mut next = Hook::open(&manager, &state, "core.session-hooks.controls", false)?;
                next.step(6000, "snapshot", true);
                command(keys, Scancode::F11);
                next.step(7000, "set", true);
                next.stop.stop();
                let fresh = manager.preferences().arrange(Slot::VideoFilter)?;
                assert_eq!(fresh.plugins[0].config["brightness"], 205);
                assert_eq!(frame(picture)?[0], 112);
                eprintln!("queued native edit cancelled after save, saved=205 current=112");
            }
        }
        if !controls && std::env::var_os("STREAMING_VIEWER_BENCH").is_some() {
            snapshot_cost(graphs, &state, sandbox);
        }
        graphs.scope.answer("revoke");
        graphs.step(6000, "snapshot", false);
        assert_eq!(frame(picture)?, vec![16; 64 * 16 * 3 / 2]);
    }
    if let (Some(keys), Some(menu)) = (&mut keys, &mut menu) {
        command(keys, Scancode::F10);
        menu.step(7000, "end", false);
        assert!(state.visible());
    }
    if sandbox && controls && meter {
        drop((menu, keys, filter, observer));
        retired_review(&manager, &state)?;
    } else if controls && !meter {
        // A fresh hook instance for each review. Check that every action
        // really reached the control plane and did not hit the cooldown.
        drop(menu);
        for (code, action) in [
            (Scancode::F6, "settings"),
            (Scancode::F7, "reconnect"),
            (Scancode::F9, "disconnect"),
            (Scancode::F10, "end"),
        ] {
            for allowed in [false, true] {
                state.set(false);
                let mut one = Hook::open(&manager, &state, "core.session-hooks.controls", sandbox)?;
                command(keys.as_mut().unwrap(), code);
                one.step(8000, action, allowed);
                assert_eq!(one.ticket, 1);
                assert_eq!(state.visible(), action == "settings" && allowed);
            }
        }
    }
    eprintln!("viewer fixtures isolated={sandbox} controls={controls} meter={meter} verified");
    Ok(())
}

#[cfg(windows)]
fn build_examples(root: &Path) -> Result<()> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../client/examples/viewer");
    for (name, role) in [
        ("controls", "desktop-input"),
        ("meter", "video-filter"),
        ("palette", "video-filter"),
        ("beacon", "video-filter"),
        ("quiet", "session-hooks"),
        ("center", "session-hooks"),
        ("light", "session-hooks"),
        ("paint", "session-hooks"),
    ] {
        let package = root.join(name).join("core-plugins");
        fs::create_dir_all(&package)?;
        for file in fs::read_dir(source.join(name))? {
            let file = file?;
            if file.path().extension().is_some_and(|x| x == "json") {
                fs::copy(file.path(), package.join(file.file_name()))?;
            }
        }
        let status = crate::fixture_compiler()?
            .current_dir(&source)
            .args([
                "-std=c11",
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-shared",
                "-I../../include",
            ])
            .arg(format!("{name}/{name}.c"))
            .arg("-o")
            .arg(package.join(format!("core.{role}.{name}.dll")))
            .status()?;
        assert!(status.success(), "{name} compilation failed");
    }
    Ok(())
}

#[cfg(not(windows))]
fn build_examples(root: &Path) -> Result<()> {
    assert!(
        Command::new("sh")
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../client/examples/viewer/build.sh"))
            .arg(root)
            .status()?
            .success()
    );
    Ok(())
}

#[test]
#[ignore = "requires SDK worker isolation and a C11 compiler"]
fn isolated_viewer_menu_and_meter_same_binary() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    build_examples(tmp.path())?;
    for name in ["controls", "meter", "palette", "beacon"] {
        for file in fs::read_dir(tmp.path().join(name).join("core-plugins"))? {
            let file = file?;
            if file
                .path()
                .extension()
                .is_some_and(|x| x == std::env::consts::DLL_EXTENSION)
            {
                eprintln!(
                    "{name} SHA256 {}",
                    hex::encode(openssl::sha::sha256(&fs::read(file.path())?))
                );
            }
        }
    }
    for sandbox in [false, true] {
        surface::run(tmp.path(), sandbox)?;
        for (controls, meter) in [(true, true), (true, false), (false, true)] {
            run(tmp.path(), sandbox, controls, meter)?;
        }
    }
    Ok(())
}

/// Optional compatibility replay. Use a synthetic sink in both modes. Callback
/// intervals differ by scheduling, so compare units, configuration and the
/// observed increase in buffered audio, not two wall-clock samples.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "explicitly trusted metered Audio Buffer fixture, dummy SDL audio and SDK isolation"]
fn isolated_audio_buffer_reports_real_callback_queue() -> Result<()> {
    use crate::local_audio::Format;
    use std::{
        thread,
        time::{Duration, Instant},
    };
    assert_eq!(std::env::var("SDL_AUDIODRIVER").as_deref(), Ok("dummy"));
    let root =
        std::path::PathBuf::from(std::env::var("STREAMING_TEST_AUDIO_DIR")?).canonicalize()?;
    let id = "core.audio-output.xanderfrangos.buffer";
    let fmt = Format {
        channels: 2,
        rate: 48000,
        speaker_mask: 3,
    };
    let replay = |sandbox: bool, ms: u32| -> Result<u32> {
        let mut arranged = Slot::Audio.arranged(&root, &[("audio-output", id)])?;
        assert_eq!(arranged.plugins.len(), 1);
        let mut selected = arranged.plugins.pop().unwrap();
        assert_eq!(selected.provider.id(), id);
        selected
            .config
            .insert("buffer".into(), format!("{ms} ms").into());
        let auth: abi::Authorize = if sandbox { isolated } else { dispatch };
        // SAFETY: explicit trusted fixture in the reference pass. The isolated
        // pass admits only the SDK broker callback table.
        let factory = unsafe { abi::Factory::prepare_with(Slot::Audio, selected, Some(auth))? };
        assert_eq!(super::image_digest(factory.module()).is_some(), sandbox);
        let mut sink = Factory::<Audio>(factory, PhantomData).open(Open {
            channels: fmt.channels,
            rate: fmt.rate,
            ..Default::default()
        })?;
        let start = Instant::now();
        let mut peak = 0;
        let mut observations = 0;
        let mut last = 0;
        for index in 0..36u64 {
            assert!(sink.audio(&[123i16; 960], fmt)?);
            if let Some(report) = sink.buffer_metrics() {
                assert_eq!(report.target_us, ms * 1000);
                assert_eq!(report.request_us, 10000);
                if last != report.sequence && report.interval_us > 0 {
                    observations += 1;
                    peak = peak.max(report.buffered_us);
                    last = report.sequence;
                }
            }
            thread::sleep(Duration::from_millis((index + 1) * 10).saturating_sub(start.elapsed()));
        }
        eprintln!(
            "Audio Buffer isolated={sandbox} target_ms={ms} observations={observations} peak_us={peak}"
        );
        assert!(observations >= 10);
        assert!(peak > 0);
        Ok(peak)
    };
    for isolated in [false, true] {
        let low = replay(isolated, 20)?;
        let high = replay(isolated, 80)?;
        assert!(high > low + 20000);
    }
    Ok(())
}
