//! Signed worker through the real broker and session assembly. Nothing in
//! this fixture injects input, opens a sound device, or starts a game.
mod encoder_policy;
mod launch;
mod samples;
use super::*;
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
use std::{fs, num::NonZeroUsize, path::PathBuf};
use streaming_host_module_state::{
    VerifiedModule, package_worker,
    permissions::{self, Action, Review, Status},
    session_config, signing_message,
};
use streaming_host_services::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};

const GRAPH: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../host/examples/session_processing.json"
));
const MANIFEST: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../host/examples/session_processing.manifest.json"
));
const ALL: &[&str] = &["audio_plan", "input_plan", "gamepad_plan", "launch_plan"];

struct Package(PathBuf);
impl Drop for Package {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Signed {
    pairing: Arc<Pairing>,
    review: Review,
    files: Package,
    _db: crate::tests::Database,
}

struct Example<'a> {
    variable: &'static str,
    id: &'static str,
    manifest: &'static [u8],
    graph: &'a str,
}

fn decide(pairing: &Pairing, r: &Review, action: Action, names: &[&str]) -> Review {
    let optional = r
        .request
        .optional
        .iter()
        .filter(|item| names.contains(&item.operation.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(optional.len(), names.len());
    permissions::decide(
        &pairing.host.database,
        permissions::Decision {
            owner: r.owner.clone(),
            scope: r.scope.clone(),
            artifact: r.artifact.clone(),
            revision: r.revision,
            action,
            confirm_combinations: vec![],
            optional,
        },
    )
    .unwrap()
}

impl Signed {
    fn install(names: &[&str], slots: u16) -> Self {
        Self::configured(names, &[42], slots, None, &[])
    }

    fn configured(
        names: &[&str],
        applications: &[u32],
        slots: u16,
        scope: Option<serde_json::Value>,
        devices: &[&[u8]],
    ) -> Self {
        Self::from_example(
            Example {
                variable: "VIBESHINE_TEST_PROCESSING_WORKER",
                id: "example.processing",
                manifest: MANIFEST,
                graph: GRAPH,
            },
            names,
            applications,
            slots,
            scope,
            devices,
        )
    }

    fn from_example(
        example: Example<'_>,
        names: &[&str],
        applications: &[u32],
        slots: u16,
        scope: Option<serde_json::Value>,
        devices: &[&[u8]],
    ) -> Self {
        let worker = PathBuf::from(
            std::env::var_os(example.variable).expect("missing standalone SDK example"),
        );
        let (db, pairing) = crate::tests::moonlight_pairing_fixture();
        let pairing = Arc::into_inner(pairing).unwrap();
        // Finish initial pairing writes before starting the supervised worker.
        // Only the live revocation below should change its test environment.
        for device in devices {
            pairing.host.trust(device, None).unwrap();
        }
        let root = db.0.with_extension("processing");
        fs::create_dir(&root).unwrap();
        let files = Package(root.clone());
        let key = SigningKey::from_bytes(&[63; 32]);
        let package = package_worker(
            VerifiedModule::read_artifact(&worker).unwrap(),
            example.manifest,
        )
        .unwrap();
        fs::write(
            root.join("plugin.pem"),
            key.verifying_key()
                .to_public_key_pem(Default::default())
                .unwrap(),
        )
        .unwrap();
        fs::write(
            root.join("plugin.sig"),
            key.sign(&signing_message(example.id, &package).unwrap())
                .to_bytes(),
        )
        .unwrap();
        fs::write(root.join("worker"), package).unwrap();
        let mut graph: serde_json::Value = serde_json::from_str(example.graph).unwrap();
        graph["processing"]["applications"] = serde_json::json!(applications);
        graph["processing"]["gamepad_slots"] = slots.into();
        if let Some(scope) = scope {
            graph["providers"][0]["session_scope"] = scope;
        }
        let path = root.join("session.json");
        fs::write(&path, serde_json::to_vec(&graph).unwrap()).unwrap();
        let store = &pairing.host.database;
        let pending = session_config::review(store, &path).unwrap().remove(0);
        assert!(
            pending
                .scope
                .contains(&format!("processing apps {applications:?}"))
        );
        if slots == 1 {
            assert!(pending.scope.contains("local gamepad slots [0]"));
        }
        let review = if pending.private_defaults {
            assert_eq!(pending.status, Status::Approved);
            assert!(pending.approved.iter().all(|op| op.is_private_storage()));
            if names.is_empty() {
                pending
            } else {
                decide(&pairing, &pending, Action::Extend, names)
            }
        } else {
            assert_eq!(pending.status, Status::Pending);
            decide(&pairing, &pending, Action::Approve, names)
        };
        assert_eq!(review.status, Status::Approved);
        assert_eq!(
            review
                .approved
                .iter()
                .filter(|op| !op.is_private_storage())
                .count(),
            names.len()
        );
        let network = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let pairing = Arc::new(pairing.with_session_workers(&path, network));
        Self {
            pairing,
            review,
            files,
            _db: db,
        }
    }

    fn begin(
        &self,
        app: u32,
        session: Option<u64>,
        settings: &StreamSettings,
    ) -> (Bindings, Watch) {
        self.pairing.extensions.begin(
            config(),
            settings,
            app,
            session,
            Instant::now() + Duration::from_secs(2),
        )
    }

    fn revoke(&self) -> Review {
        let review = decide(&self.pairing, &self.review, Action::Revoke, &[]);
        assert_eq!(review.status, Status::Revoked);
        review
    }

    fn isolation(&self) -> permissions::Isolation {
        let isolation = permissions::list(&self.pairing.host.database)
            .unwrap()
            .into_iter()
            .find(|r| {
                r.owner == self.review.owner
                    && r.scope == self.review.scope
                    && r.artifact == self.review.artifact
                    && r.revision == self.review.revision
            })
            .and_then(|r| r.isolation)
            .unwrap();
        assert_eq!(
            isolation.backend,
            if cfg!(windows) {
                "appcontainer"
            } else {
                "bubblewrap"
            }
        );
        assert_eq!(isolation.active, 1);
        isolation
    }
}

pub(super) struct PlaySetup {
    pub pairs: Vec<[u128; 2]>,
    pub isolation: permissions::Isolation,
}

pub(super) fn signed_bindings() -> (Bindings, impl Fn(), PlaySetup) {
    let fixture = Signed::install(ALL, 1);
    let blank = Extensions::default();
    // Registration, signature verification and worker startup are already
    // complete. Time only PLAY setup, with no game or endpoint opened.
    let prepare = |extensions: &Extensions, expected| {
        let cfg = config();
        let settings = settings();
        let deadline = Instant::now() + Duration::from_secs(2);
        let start = Instant::now();
        let (bindings, _watch) = extensions.begin(cfg, &settings, 42, None, deadline);
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(states(&bindings), [expected; 4]);
        elapsed
    };
    let off = || prepare(&blank, false);
    let on = || prepare(&fixture.pairing.extensions, true);
    let setup = (0..128)
        .map(|i| {
            if i % 2 == 0 {
                [off(), on()]
            } else {
                let signed = on();
                [off(), signed]
            }
        })
        .collect();
    let (bindings, watch) = fixture.begin(42, None, &settings());
    assert_eq!(states(&bindings), [true; 4]);
    // Confirm the actual worker in this host before timing endpoint work.
    // Never report a fallback route as an isolated-worker measurement.
    let isolation = fixture.isolation();
    (
        bindings,
        move || {
            // Keep the PLAY active throughout the post-revocation measurements.
            let _keep_active = &watch;
            fixture.revoke();
        },
        PlaySetup {
            pairs: setup,
            isolation,
        },
    )
}

fn states(b: &Bindings) -> [bool; 4] {
    [
        b.audio_plan().is_some_and(|v| v.current().is_some()),
        b.input_plan().is_some_and(|v| v.current().is_some()),
        b.gamepad_plan().is_some_and(|v| v.current().is_some()),
        b.launch_plan().is_some_and(|v| v.current().is_some()),
    ]
}

fn pointer(hooks: &mut InputHooks) -> i32 {
    let mut output = None;
    let mut decision = Decision::default();
    hooks
        .run(
            InputEvent::PointerMove { dx: 12, dy: 0 },
            &mut decision,
            Result::is_ok,
            |e, d| {
                if let InputEvent::PointerMove { dx, .. } = e {
                    output = Some(dx);
                }
                d.fulfill(Ok(()))
            },
        )
        .unwrap();
    assert_eq!(decision, Decision::fulfilled());
    output.unwrap()
}

fn check_controls(hooks: &mut (InputHooks, FeedbackHooks), active: bool) {
    use super::processing_perf::{effects, stick};
    assert_eq!(pointer(&mut hooks.0), if active { 9 } else { 12 });
    for pad in [0, 1] {
        let mut decision = Decision::default();
        hooks
            .0
            .run(stick(pad, false), &mut decision, Result::is_ok, |e, d| {
                assert_eq!(e, stick(pad, active));
                d.fulfill(Ok(()))
            })
            .unwrap();
        assert_eq!(decision, Decision::fulfilled());
    }
    let mut decision = Decision::default();
    let feedback = hooks
        .1
        .run((), &mut decision, Result::is_ok, |(), d| {
            d.fulfill(Ok(effects(false)))
        })
        .unwrap();
    assert_eq!(decision, Decision::fulfilled());
    assert_eq!(feedback, effects(active));
}

#[test]
#[ignore = "build the signed SDK session_processing example and set VIBESHINE_TEST_PROCESSING_WORKER"]
fn signed_endpoint_plans_bind_client_and_seat_at_each_play() {
    use crate::{client::stream::Session, moonlight::certificate_id};
    use data_encoding::HEXLOWER;
    use serde_json::json;
    let primary = b"primary device";
    let second = b"second device";
    let client = HEXLOWER.encode(&certificate_id(primary));
    let f = Signed::configured(
        ALL,
        &[42, 43],
        3,
        Some(json!({
            "clients": [client], "seats": ["primary"],
            "applications": [42, 44], "gamepad_slots": 1
        })),
        &[primary, second],
    );
    assert!(f.review.scope.contains("primary"));
    let begin = |cert: &[u8], is_primary, app, retained| {
        let device = f
            .pairing
            .client(Some(cert), streaming_host_sdk::client::Signal::Ordinary)
            .unwrap();
        let session = Arc::new(Session::new(device, Default::default()));
        let ext = f
            .pairing
            .extensions
            .for_connection(&f.pairing, Some(&session), is_primary);
        ext.begin(
            config(),
            &settings(),
            app,
            retained,
            Instant::now() + Duration::from_secs(2),
        )
    };
    let (missing, _watch) = f.begin(42, None, &settings());
    assert_eq!(states(&missing), [false; 4]);
    for app in [43, 44] {
        // Neither the graph nor the provider can expand the other's scope.
        let (excluded, _watch) = begin(primary, true, app, None);
        assert_eq!(states(&excluded), [false; 4]);
    }
    let (first, mut watch) = begin(primary, true, 42, None);
    let id = watch.session_id().unwrap();
    assert_eq!(states(&first), [true; 4]);
    watch.activate();
    watch.connected();

    // Both routes have a controller at local slot zero and stay open through
    // pause and grant withdrawal. Inspect the actual input and rumble output.
    let (other, mut independent) = begin(second, true, 42, None);
    assert_ne!(independent.session_id(), Some(id));
    assert_eq!(states(&other), [false; 4]);
    independent.activate();
    independent.connected();
    let scope = ProviderScope::new(Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())));
    let controls = |bindings: &Bindings| {
        bindings.input(
            &scope.context(),
            #[cfg(windows)]
            None,
        )
    };
    let mut first_controls = controls(&first);
    let mut other_controls = controls(&other);
    check_controls(&mut first_controls, true);
    check_controls(&mut other_controls, false);
    watch.pause();
    check_controls(&mut first_controls, false);

    // A retained session ID alone grants no authority on another seat.
    let (moved, moved_watch) = begin(primary, false, 42, Some(id));
    assert_eq!(states(&moved), [false; 4]);
    drop(moved_watch);
    let (resumed, mut active) = begin(primary, true, 42, Some(id));
    assert_eq!(states(&resumed), [true, true, true, false]);
    watch.reattach();
    active.activate();
    active.connected();
    let mut resumed_controls = controls(&resumed);
    check_controls(&mut resumed_controls, true);
    check_controls(&mut first_controls, false);
    check_controls(&mut other_controls, false);
    f.revoke();
    check_controls(&mut resumed_controls, false);
    check_controls(&mut other_controls, false);

    let path = f.files.0.join("session.json");
    let mut graph: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    graph["providers"][0]["session_scope"]["seats"] = json!(["primary", "viewer"]);
    fs::write(&path, serde_json::to_vec(&graph).unwrap()).unwrap();
    let changed = session_config::review(&f.pairing.host.database, &path)
        .unwrap()
        .remove(0);
    assert_eq!(changed.status, Status::Pending);
    assert_ne!(changed.scope, f.review.scope);
    assert_eq!(changed.artifact, f.review.artifact);
    for malformed in [
        json!(null),
        json!({"seats": null}),
        json!({"seat": "primary"}),
    ] {
        graph["providers"][0]["session_scope"] = malformed;
        fs::write(&path, serde_json::to_vec(&graph).unwrap()).unwrap();
        assert!(session_config::review(&f.pairing.host.database, &path).is_err());
    }
}

#[test]
#[ignore = "build the signed SDK session_processing example and set VIBESHINE_TEST_PROCESSING_WORKER"]
fn signed_endpoint_plans_follow_approval_and_play_lifetime() {
    let f = Signed::install(ALL, 1);
    let (unassigned, _other) = f.begin(43, None, &settings());
    assert_eq!(states(&unassigned), [false; 4]);
    let (first, mut watch) = f.begin(42, None, &settings());
    assert_eq!(states(&first), [true; 4]);
    let id = watch.session_id().unwrap();
    let launch = first.launch_plan().unwrap();
    assert!(
        launch
            .current()
            .unwrap()
            .matches(&first.bound.as_ref().unwrap().info)
    );
    watch.activate();
    watch.connected();
    let (other, mut independent) = f.begin(42, None, &settings());
    assert_eq!(states(&other), [true; 4]);
    assert_ne!(independent.session_id(), Some(id));
    watch.pause();
    assert_eq!(states(&first), [false; 4]);
    assert!(launch.current().is_none());
    assert_eq!(states(&other), [true; 4]);
    let (resumed, mut active) = f.begin(42, Some(id), &settings());
    assert_eq!(states(&resumed), [true, true, true, false]);
    watch.reattach();
    active.activate();
    active.connected();
    independent.pause();
    assert_eq!(states(&other), [false; 4]);
    let logger = Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into()));
    let scope = ProviderScope::new(logger.clone());
    let (mut input, _) = resumed.input(
        &scope.context(),
        #[cfg(windows)]
        None,
    );
    let mut audio = resumed.audio_processing(&logger).unwrap();
    let mut block = [[10000i16, -10000]; 240];
    audio.apply(&mut block);
    assert_eq!(block, [[5000, -10000]; 240]);
    assert_eq!(pointer(&mut input), 9);
    let revoked = f.revoke();
    assert_eq!(pointer(&mut input), 12);
    let mut block = [[10000, -10000]; 240];
    audio.apply(&mut block);
    assert_eq!(block, [[10000, -10000]; 240]);
    assert_eq!(states(&resumed), [false; 4]);
    let next = decide(&f.pairing, &revoked, Action::Approve, ALL);
    assert_eq!(next.status, Status::Approved);
    assert_eq!(states(&resumed), [false; 4]);
    let (stale, _watch) = f.begin(42, None, &settings());
    assert_eq!(states(&stale), [false; 4]);
}

#[test]
#[ignore = "build the signed SDK session_processing example and set VIBESHINE_TEST_PROCESSING_WORKER"]
fn signed_endpoint_plans_respect_slot_and_operation_scope() {
    let f = Signed::install(&["audio_plan", "gamepad_plan"], 2);
    // The worker requests slot zero. Approval is for slot one only.
    let (active, watch) = f.begin(42, None, &settings());
    assert_eq!(states(&active), [true, false, false, false]);
    drop(watch);
    assert_eq!(states(&active), [false; 4]);
    let (disabled, _watch) = f.begin(
        42,
        None,
        &StreamSettings {
            audio: false,
            controller: false,
            ..settings()
        },
    );
    assert_eq!(states(&disabled), [false; 4]);

    // The graph allows both slots, but this provider may target only slot one.
    let subset = Signed::configured(
        &["audio_plan", "gamepad_plan"],
        &[42],
        3,
        Some(serde_json::json!({"gamepad_slots": 2})),
        &[],
    );
    let (scoped, _watch) = subset.begin(42, None, &settings());
    assert_eq!(states(&scoped), [true, false, false, false]);
}

#[test]
#[ignore = "build the signed SDK session_processing example and set VIBESHINE_TEST_PROCESSING_WORKER"]
fn signed_endpoint_plans_keep_launch_optional_and_bound_to_the_reviewed_scope() {
    let f = Signed::install(&["launch_plan"], 0);
    // Optional hooks must leave the last part of a PLAY deadline to the host.
    let (late, _late_watch) = f.pairing.extensions.begin(
        config(),
        &settings(),
        42,
        None,
        Instant::now() + Duration::from_millis(1),
    );
    assert_eq!(states(&late), [false; 4]);
    let (first, watch) = f.begin(42, None, &settings());
    assert_eq!(states(&first), [false, false, false, true]);
    let retained = watch.session_id();
    drop(watch); // rollback before activation
    assert_eq!(states(&first), [false; 4]);
    let (resumed, _resume) = f.begin(42, retained, &settings());
    assert_eq!(states(&resumed), [false; 4]);

    // Keep both signed bytes and publisher unchanged. Expanding only the
    // target list must not inherit the previous launch approval.
    let path = f.files.0.join("session.json");
    let mut graph: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    graph["processing"]["applications"] = serde_json::json!([42, 43]);
    fs::write(&path, serde_json::to_vec(&graph).unwrap()).unwrap();
    let review = session_config::review(&f.pairing.host.database, &path)
        .unwrap()
        .remove(0);
    assert_eq!(review.status, Status::Pending);
    assert_ne!(review.scope, f.review.scope);
    assert_eq!(review.artifact, f.review.artifact);
}

#[test]
#[ignore = "build the signed SDK session_processing example and set VIBESHINE_TEST_PROCESSING_WORKER"]
fn signed_endpoint_plans_apply_channel_curves_and_withdraw_together() {
    use super::processing_perf::{effects, stick};
    let f = Signed::configured(
        &["input_plan", "gamepad_plan", "audio_plan"],
        &[44],
        1,
        None,
        &[],
    );
    let (stream, mut watch) = f.begin(44, None, &settings());
    assert_eq!(states(&stream), [true, true, true, false]);
    watch.activate();
    watch.connected();
    let logger = Logger::stderr("processing");
    let scope = ProviderScope::new(logger.clone());
    let (mut input, mut feedback) = stream.input(
        &scope.context(),
        #[cfg(windows)]
        None,
    );
    let mut audio = stream.audio_processing(&logger).unwrap();
    for active in [true, false] {
        if !active {
            f.revoke();
        }
        let original = [[0, 4000], [-4001, 12000], [i16::MIN, i16::MAX]];
        let mut pcm = original;
        audio.apply(&mut pcm);
        assert_eq!(
            pcm,
            if active {
                [[1000, 3000], [0, 4999], [-7096, 7095]]
            } else {
                original
            }
        );
        let mut expected = stick(0, false);
        if active
            && let InputEvent::GamepadState {
                left_trigger,
                right_trigger,
                left_x,
                left_y,
                right_x,
                right_y,
                ..
            } = &mut expected
        {
            *left_trigger = 9;
            *right_trigger = 5;
            *left_x = -1100;
            *left_y = 6000;
            *right_x = 0;
            *right_y = -24576;
        }
        let motion = InputEvent::PointerMove { dx: 12, dy: -12 };
        for (source, target) in [
            (
                motion,
                if active {
                    InputEvent::PointerMove { dx: 6, dy: -15 }
                } else {
                    motion
                },
            ),
            (stick(0, false), expected),
            (stick(1, false), stick(1, false)),
        ] {
            let mut decision = Decision::default();
            input
                .run(source, &mut decision, Result::is_ok, |event, d| {
                    assert_eq!(event, target);
                    d.fulfill(Ok(()))
                })
                .unwrap();
            assert_eq!(decision, Decision::fulfilled());
        }
        let mut decision = Decision::default();
        let result = feedback
            .run((), &mut decision, Result::is_ok, |(), d| {
                d.fulfill(Ok(effects(false)))
            })
            .unwrap();
        let mut expected = effects(false);
        if active {
            expected[0].effect = GamepadEffect::Rumble {
                low: 2000,
                high: 250,
            };
            if let GamepadEffect::HapticsPcm(samples) = &mut expected[1].effect {
                for frame in samples.as_chunks_mut::<4>().0 {
                    frame[2..].copy_from_slice(&(-500i16).to_le_bytes());
                }
            } else {
                panic!("missing PCM fixture")
            }
        }
        assert_eq!(result, expected);
        assert_eq!(decision, Decision::fulfilled());
    }
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "set STREAMING_TEST_CPU_PROCESSOR to the SDK cpu_processor example"]
fn signed_cpu_play_matches_authorized_source_and_retires_each_generation() {
    use crate::{client::stream::Session, moonlight::certificate_id};
    use streaming_host_sdk::encoder::{CpuFrame, CpuPlane, EncoderFrame, FrameKind, PixelFormat};
    let primary = b"paired processor client";
    let other = b"second processor client";
    let (db, pairing) = crate::tests::moonlight_pairing_fixture();
    let mut pairing = Arc::into_inner(pairing).unwrap();
    for cert in [primary.as_slice(), other.as_slice()] {
        pairing.host.trust(cert, None).unwrap();
    }
    let root = db.0.with_extension("signed-pixels");
    fs::create_dir(&root).unwrap();
    let _files = Package(root.clone());
    let key = SigningKey::from_bytes(&[61; 32]);
    let path = PathBuf::from(std::env::var_os("STREAMING_TEST_CPU_PROCESSOR").unwrap());
    let package = package_worker(
        VerifiedModule::read_artifact(&path).unwrap(),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../host/examples/cpu_processor.manifest.json"
        )),
    )
    .unwrap();
    fs::write(
        root.join("plugin.pem"),
        key.verifying_key()
            .to_public_key_pem(Default::default())
            .unwrap(),
    )
    .unwrap();
    fs::write(root.join("worker"), &package).unwrap();
    let path = root.join("deploy.json");
    for (id, access) in [("example.blank", "write"), ("example.invert", "transform")] {
        fs::write(
            root.join("plugin.sig"),
            key.sign(&signing_message(id, &package).unwrap()).to_bytes(),
        )
        .unwrap();
        let config = serde_json::json!({
            "package":{"id":id,"executable":"worker","signature":"plugin.sig","pinned_key":"plugin.pem"},
            "selection":{"client":data_encoding::HEXLOWER.encode(&certificate_id(primary)), "seat":"primary","app_id":42,
              "format":{"width":2,"height":1}, "access":access,"timeout_ms":100}
        });
        fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        pairing = pairing.with_signed_cpu_processor(&path).unwrap();
    }
    let pairing = Arc::new(pairing);
    let scope = ProviderScope::new(Logger::stderr("play-cpu"));
    let begin = |cert: &[u8], main, app, retained, kind| {
        let device = pairing
            .client(Some(cert), streaming_host_sdk::client::Signal::Ordinary)
            .unwrap();
        let session = Arc::new(Session::new(device, Default::default()));
        let ext = pairing
            .extensions
            .for_connection(&pairing, Some(&session), main);
        let mut request = config();
        request.mode.width = 2;
        request.mode.height = 1;
        let (bindings, watch) = ext.begin(
            request,
            &settings(),
            app,
            retained,
            Instant::now() + Duration::from_secs(3),
        );
        (
            bindings.desktop_encoder(&scope.context(), None, kind),
            watch,
        )
    };
    let run = |hooks: &mut EncoderHooks| {
        let frame = EncoderFrame::Cpu(CpuFrame {
            width: 2,
            height: 1,
            format: PixelFormat::Bgra8,
            color: None,
            sequence: 71,
            timestamp_ns: 99,
            bytes: vec![12; 8],
            planes: vec![CpuPlane {
                offset: 0,
                stride: 8,
            }],
        });
        let mut out = Vec::new();
        hooks
            .run(
                frame,
                &mut Decision::default(),
                streaming_host_sdk::stream::frame_observation,
                |frame, d| {
                    let EncoderFrame::Cpu(cpu) = frame else {
                        panic!()
                    };
                    assert_eq!((cpu.sequence, cpu.timestamp_ns), (71, 99));
                    out = cpu.bytes;
                    d.fulfill(Ok(None))
                },
            )
            .unwrap();
        out
    };
    let kind = FrameKind::Cpu(PixelFormat::Bgra8);
    for (who, main, app, input) in [
        (other.as_slice(), true, 42, kind),
        (primary, false, 42, kind),
        (primary, true, 43, kind),
        (primary, true, 42, FrameKind::DmaBuf),
    ] {
        let (mut hooks, _watch) = begin(who, main, app, None, input);
        assert_eq!(run(&mut hooks), [12; 8]);
    }
    let rows = || {
        permissions::list(&pairing.host.database)
            .unwrap()
            .into_iter()
            .filter(|r| r.scope.contains("CPU processor"))
            .collect::<Vec<_>>()
    };
    assert!(rows().is_empty());
    let (mut hooks, mut watch) = begin(primary, true, 42, None, kind);
    let id = watch.session_id().unwrap();
    watch.activate();
    watch.connected();
    // Zero input, invert twice. A reversed stack would leave white RGB.
    assert_eq!(run(&mut hooks), [0; 8]);
    assert_eq!(rows().len(), 2);
    watch.pause();
    assert_eq!(run(&mut hooks), [12; 8]);
    let (mut resumed, _watch) = begin(primary, true, 42, Some(id), kind);
    assert_eq!(run(&mut resumed), [0; 8]);
    assert_eq!(run(&mut hooks), [12; 8]);
    let write = rows()
        .into_iter()
        .find(|r| r.owner.ends_with(":example.blank"))
        .unwrap();
    assert!(write.scope.contains("write from zeroed input"));
    decide(&pairing, &write, Action::Revoke, &[]);
    assert_eq!(run(&mut resumed), [243, 243, 243, 12, 243, 243, 243, 12]);
    let invert = rows()
        .into_iter()
        .find(|r| r.owner.ends_with(":example.invert"))
        .unwrap();
    decide(&pairing, &invert, Action::Revoke, &[]);
    assert_eq!(run(&mut resumed), [12; 8]);
    let (mut denied, _watch) = begin(primary, true, 42, Some(id), kind);
    assert_eq!(run(&mut denied), [12; 8]);
}
