use super::super::color::{Pixels, transform};
use super::*;
use streaming_host_sdk::{
    encoder::{
        ColorInfo, ColorRange, ColorSpace, CpuFrame, CpuPlane, EncoderConfig, EncoderFrame,
        FrameKind, FrameRate, PixelFormat,
    },
    session::{ColorMatrix, FRAME_PLAN},
};

fn tint() -> ColorMatrix {
    ColorMatrix::new([[500, 0, 0, 500], [0, 500, 0, 0], [0, 0, 500, 0]]).unwrap()
}

fn input(format: PixelFormat) -> EncoderFrame {
    EncoderFrame::Cpu(CpuFrame {
        width: 1,
        height: 2,
        format,
        color: Some(ColorInfo {
            space: ColorSpace::Srgb,
            range: ColorRange::Full,
            hdr: None,
        }),
        sequence: 91,
        timestamp_ns: 12345,
        bytes: vec![39, 10, 20, 30, 45, 198, 199, 0, 0, 0, 255],
        planes: vec![CpuPlane {
            offset: 1,
            stride: 6,
        }],
    })
}

fn encoded(bindings: &Bindings, format: PixelFormat, matrix: Option<ColorMatrix>) -> Vec<u8> {
    let scope = ProviderScope::new(Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into())));
    let mut hooks = bindings.picture_encoder(&scope.context(), matrix);
    let mut pixels = None;
    let frame = input(format);
    let expected_color = frame.color();
    let mut decision = Decision::fulfilled();
    hooks
        .run(
            frame,
            &mut decision,
            streaming_host_sdk::stream::frame_observation,
            |frame, d| {
                assert_eq!((frame.sequence(), frame.timestamp_ns()), (91, 12345));
                assert_eq!(frame.color(), expected_color);
                let EncoderFrame::Cpu(cpu) = frame else {
                    panic!()
                };
                assert_eq!((cpu.planes[0].offset, cpu.planes[0].stride), (1, 6));
                pixels = Some(cpu.bytes);
                d.fulfill(Ok(None))
            },
        )
        .unwrap();
    assert_eq!(decision, Decision::fulfilled());
    pixels.unwrap()
}

#[test]
fn frame_plan_runs_once_preserving_timing_layout_channels_and_alpha() {
    let plain = Bindings::default();
    let swap = ColorMatrix::new([[0, 0, 1000, 0], [0, 1000, 0, 0], [1000, 0, 0, 0]]).unwrap();
    assert_eq!(
        encoded(&plain, PixelFormat::Rgba8, Some(swap)),
        [39, 30, 20, 10, 45, 198, 199, 0, 0, 0, 255]
    );
    assert_eq!(
        encoded(&plain, PixelFormat::Rgba8, None),
        [39, 10, 20, 30, 45, 198, 199, 0, 0, 0, 255]
    );
    assert_eq!(
        encoded(&plain, PixelFormat::Rgba8, Some(tint())),
        [39, 133, 10, 15, 45, 198, 199, 128, 0, 0, 255]
    );
    assert_eq!(
        encoded(&plain, PixelFormat::Bgra8, Some(tint())),
        [39, 5, 10, 143, 45, 198, 199, 0, 0, 128, 255]
    );
}

fn video(input: FrameKind) -> EncoderConfig {
    EncoderConfig::new(
        Codec::H264,
        1280,
        720,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        4_000_000,
        input,
    )
}

#[test]
fn unsupported_colors_preserve_the_frame_and_never_enable_gpu_tuning() {
    let mut ext = Extensions::default();
    let logger = Logger::new(|_| Err(std::io::ErrorKind::BrokenPipe.into()));
    ext.listeners.add(Plan(StreamPlan::default()), &logger);
    let (mut bindings, _watch) = bind(&ext, None);
    Arc::get_mut(bindings.bound.as_mut().unwrap())
        .unwrap()
        .color = Some(super::super::Leased::for_test(tint()).0);
    let mut config = video(FrameKind::DmaBuf);
    config.color.space = ColorSpace::Bt2020Pq;
    assert!(bindings.prepare_color(&mut config, &logger).is_none());
    assert!(ColorMatrix::from_tuning(&config.tuning).is_none());
    config.color.space = ColorSpace::Bt709;
    assert!(bindings.prepare_color(&mut config, &logger).is_none());
    assert_eq!(
        ColorMatrix::from_tuning(&config.tuning),
        cfg!(target_os = "linux").then_some(tint())
    );
    let mut config = video(FrameKind::Cpu(PixelFormat::Nv12));
    assert!(bindings.prepare_color(&mut config, &logger).is_none());
    assert!(config.tuning.is_empty());
    let EncoderFrame::Cpu(mut frame) = input(PixelFormat::Rgba8) else {
        panic!()
    };
    let original = frame.bytes.clone();
    frame.color.as_mut().unwrap().space = ColorSpace::Bt2020Pq;
    assert!(!transform(&mut frame, &Pixels::compile(tint())));
    frame.color = None;
    frame.planes[0].stride = usize::MAX;
    assert!(!transform(&mut frame, &Pixels::compile(tint())));
    assert_eq!(frame.bytes, original);
}

#[test]
#[ignore = "build the standalone SDK frame_plan example and set VIBESHINE_TEST_FRAME_PLAN_WORKER"]
fn signed_frame_plan_requires_specific_authority_on_every_play() -> Result<(), crate::Error> {
    exercise_signed_frame_plan(|_, _, _| Ok(()))
}

fn exercise_signed_frame_plan(
    check: impl Fn(&Bindings, &streaming_host_services::NetworkHost, bool) -> Result<(), crate::Error>,
) -> Result<(), crate::Error> {
    use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePublicKey};
    use std::{fs, num::NonZeroUsize, path::PathBuf};
    use streaming_host_module_state::{
        VerifiedModule, package_worker,
        permissions::{self, Action, Review},
        session_config, signing_message,
    };
    use streaming_host_sdk::interfaces::InterfaceError;
    use streaming_host_services::{MemoryAuditRecorder, NetworkHost, StderrEmergencyLog};
    let worker = PathBuf::from(
        std::env::var_os("VIBESHINE_TEST_FRAME_PLAN_WORKER").expect("missing worker"),
    );
    let (db, pairing) = crate::tests::moonlight_pairing_fixture();
    let mut pairing = Arc::into_inner(pairing).unwrap();
    struct Package(PathBuf);
    impl Drop for Package {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let root = db.0.with_extension("color");
    fs::create_dir(&root)?;
    let _cleanup = Package(root.clone());
    let key = SigningKey::from_bytes(&[17; 32]);
    let path = root.join("graph.json");
    fs::write(
        root.join("plugin.pem"),
        key.verifying_key().to_public_key_pem(Default::default())?,
    )?;
    fs::write(
        &path,
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../host/examples/frame_plan.json"
        )),
    )?;
    let image = VerifiedModule::read_artifact(&worker)?;
    let sign = |manifest: &[u8]| -> Result<(), crate::Error> {
        let package = package_worker(image.clone(), manifest)?;
        fs::write(
            root.join("plugin.sig"),
            key.sign(&signing_message("example.color", &package)?)
                .to_bytes(),
        )?;
        fs::write(root.join("worker"), package)?;
        Ok(())
    };
    let store = pairing.host.database.clone();
    let decide = |r: Review, action| {
        permissions::decide(
            &store,
            permissions::Decision {
                owner: r.owner,
                scope: r.scope,
                artifact: r.artifact,
                revision: r.revision,
                action,
                confirm_combinations: vec![],
                optional: vec![],
            },
        )
    };
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let settings = pairing.plugin_settings.clone();
    let load = || session_config::load(&path, settings.clone(), network.clone());
    // The correct publisher and callback are insufficient without a grant.
    sign(br#"{"version":2,"drivers":[],"privileges":{"level":"user","optional":[{"interface":"streaming.worker","major":1,"operation":"frame_plan"}]}}"#)?;
    let denied = decide(
        session_config::review(&store, &path)?.remove(0),
        Action::Approve,
    )?;
    assert!(denied.approved.is_empty());
    let (original, _watch) = bind(
        &{
            let mut e = Extensions::default();
            e.listeners
                .add(Plan(StreamPlan::default()), &Logger::stderr("test"));
            e
        },
        None,
    );
    let info = original.bound.unwrap().info;
    {
        let graph = load()?;
        assert!(graph.provider_owner("example.color", 1).is_some());
        let grants = graph.hook_grants(FRAME_PLAN.name()).unwrap();
        let host = graph.builtin("moonlight", &grants)?;
        let reply = FRAME_PLAN.broadcast(&host, &info)?;
        assert!(matches!(reply[0].reply, Err(InterfaceError::Denied)));
    }
    sign(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../host/examples/frame_plan.manifest.json"
    )))?;
    let mut selected: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
    selected["providers"][0]["session_scope"] = serde_json::json!({"applications":[1]});
    fs::write(&path, serde_json::to_vec(&selected)?)?;
    let pending = session_config::review(&store, &path)?.remove(0);
    assert!(load()?.provider_owner("example.color", 1).is_none());
    let approval = decide(pending, Action::Approve)?;
    let graph = load()?;
    {
        let grants = graph.hook_grants(FRAME_PLAN.name()).unwrap();
        let wrong = graph.builtin("other", &grants)?;
        assert!(matches!(
            FRAME_PLAN.broadcast(&wrong, &info)?[0].reply,
            Err(InterfaceError::Denied)
        ));
    }
    pairing = pairing.with_session_interfaces(graph);
    let (other, _other_watch) = pairing.extensions.begin(
        config(),
        &super::settings(),
        2,
        None,
        Instant::now() + Duration::from_secs(2),
    );
    let (first, watch) = bind(&pairing.extensions, None);
    let id = watch.session_id().unwrap();
    let (resumed, _resumed_watch) = bind(&pairing.extensions, Some(id));
    let mut config = video(FrameKind::Cpu(PixelFormat::Rgba8));
    let logger = Logger::stderr("frame-plan");
    let unchanged = other.prepare_color(&mut config, &logger);
    assert!(unchanged.is_none());
    assert_eq!(encoded(&other, PixelFormat::Rgba8, unchanged)[7], 0);
    check(&other, &network, false)?;
    for (n, b) in [first.clone(), resumed].into_iter().enumerate() {
        let plan = b.prepare_color(&mut config, &logger);
        assert_eq!(plan, Some(tint()));
        assert_eq!(encoded(&b, PixelFormat::Rgba8, plan)[7], 128);
        check_tinted_keyframe(b, &network, &root, n)?;
    }
    check(&first, &network, true)?;
    let revoked = decide(approval, Action::Revoke)?;
    check(&first, &network, false)?;
    assert!(first.prepare_color(&mut config, &logger).is_none());
    assert_eq!(encoded(&first, PixelFormat::Rgba8, Some(tint()))[7], 0);
    assert!(
        bind(&pairing.extensions, Some(id))
            .0
            .prepare_color(&mut config, &logger)
            .is_none()
    );
    decide(revoked, Action::Approve)?;
    assert!(
        bind(&pairing.extensions, None)
            .0
            .prepare_color(&mut config, &logger)
            .is_none()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run via hardware_processor.py with STREAMING_TEST_I915_PLAY and VIBESHINE_TEST_FRAME_PLAN_WORKER"]
fn signed_frame_plan_on_calibrated_i915_worker_output() -> Result<(), crate::Error> {
    use std::{
        io::Write,
        os::fd::AsFd,
        process::{Command, Stdio},
    };
    use streaming_host_sdk::stream::dmabuf::{
        DmaBufFrame, DmaBufPlane, FrameColor, GammaLut, GammaLutSource,
    };
    use streaming_host_services::encoder::{EncoderRegistry, EncoderSelection};

    let node = std::env::var("STREAMING_RENDER_NODE")?;
    let minor: u32 = node
        .strip_prefix("/dev/dri/renderD")
        .ok_or("expected render node")?
        .parse()?;
    assert!(minor >= 128 && node == format!("/dev/dri/renderD{minor}"));
    let driver = std::fs::canonicalize(format!("/sys/class/drm/renderD{minor}/device/driver"))?;
    assert_eq!(driver.file_name().unwrap(), "i915");
    // mirror.rs generated, mirrored and checked every pixel before passing
    // this completed DMA-BUF on stdin. Its green channel is the row number.
    let plane = std::io::stdin().as_fd().try_clone_to_owned()?;
    let mut entries = vec![[0; 3]; 256];
    entries[128][1] = u16::MAX;
    let lut = GammaLut::new(
        GammaLutSource {
            drm_card: 0,
            crtc_id: 1,
            blob_id: 1,
        },
        entries,
    )
    .unwrap();
    exercise_signed_frame_plan(|bindings, network, approved| {
        let logger = Logger::stderr("calibrated-frame-plan");
        let mut registry = EncoderRegistry::default();
        // The host whitelists the specific SDR conversions that may fold
        // in a frame plan. An unqualified provider must never apply one.
        crate::encoder::register_builtin(&mut registry);
        bindings.attach_encoder_policy(&mut registry);
        let mut config = video(FrameKind::DmaBuf);
        config.width = 256;
        config.height = 256;
        config.adapter = Some(node.clone());
        config.color.space = ColorSpace::Bt709;
        config.color.range = ColorRange::Limited;
        bindings.configure_encoder(&mut config);
        assert!(bindings.prepare_color(&mut config, &logger).is_none());
        assert_eq!(
            ColorMatrix::from_tuning(&config.tuning),
            approved.then(tint)
        );
        let owner = bindings.clone();
        let encoder = registry.start_with_hooks(
            config,
            network.manage_request(|_| {}),
            EncoderSelection::Require("software".into()),
            move |ctx| owner.picture_encoder(ctx, None),
        )?;
        encoder.activate(network.manage_session(|_| {}))?;
        let mut frame = Some(EncoderFrame::DmaBuf(DmaBufFrame {
            width: 256,
            height: 256,
            fourcc: u32::from_le_bytes(*b"XR24"),
            modifier: 0,
            sequence: 40,
            timestamp_ns: 40_000_000,
            color: FrameColor::Srgb,
            gamma_lut: Some(lut.clone()),
            planes: vec![DmaBufPlane {
                dma_buf: plane.try_clone()?,
                pitch: 1024,
                offset: 0,
                acquire_fence: None,
            }],
        }));
        let units = crate::encoder::check_keyframe(&encoder, |_| Ok(frame.take()))?;
        let first = &units[0];
        assert!(first.keyframe);
        assert_eq!((first.sequence, first.timestamp_ns), (40, 40_000_000));
        let mut decoder = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-xerror",
                "-f",
                "h264",
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-pix_fmt",
                "yuv420p",
                "-f",
                "rawvideo",
                "pipe:1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        decoder.stdin.take().unwrap().write_all(&first.bytes)?;
        let decoded = decoder.wait_with_output()?;
        assert!(decoded.status.success());
        assert_eq!(decoded.stdout.len(), 256 * 256 * 3 / 2);
        // BT.709 limited range. Calibration leaves only a green row. The
        // authorized matrix then mixes every pixel with 50% solid red.
        let (peak, base) = if approved { (118, 39) } else { (173, 16) };
        for (i, &y) in decoded.stdout[..256 * 256].iter().enumerate() {
            let target = if i / 256 == 128 { peak } else { base };
            assert!(
                y.abs_diff(target) <= 4,
                "pixel {i}: Y={y}, expected {target}"
            );
        }
        println!(
            "Signed frame plan approved={approved}, checked 65536 luma samples, peak={} base={}",
            decoded.stdout[128 * 256],
            decoded.stdout[0]
        );
        Ok(())
    })
}

// Exercise the real encoder hook on the first picture, including resume.
pub(super) fn encode_keyframe(
    bindings: Bindings,
    network: &streaming_host_services::NetworkHost,
) -> Result<Vec<u8>, crate::Error> {
    Ok(
        encode_sample(bindings, network, 0, || [0, 0, 0, 255].repeat(320 * 180))?
            .into_iter()
            .flat_map(|unit| unit.bytes)
            .collect(),
    )
}

pub(super) fn encode_sample(
    bindings: Bindings,
    network: &streaming_host_services::NetworkHost,
    mut sequence: u64,
    picture: impl Fn() -> Vec<u8>,
) -> Result<Vec<streaming_host_sdk::encoder::AccessUnit>, crate::Error> {
    use streaming_host_services::encoder::{EncoderRegistry, EncoderSelection};
    let mut registry = EncoderRegistry::default();
    let logger = Logger::stderr("frame-plan");
    registry.add_builtin(
        "streaming.encode",
        Arc::new(streaming_host_encode::FfmpegProvider::default()),
        logger.clone(),
    );
    bindings.attach_encoder_policy(&mut registry);
    let mut config = video(FrameKind::Cpu(PixelFormat::Rgba8));
    config.width = 320;
    config.height = 180;
    bindings.configure_encoder(&mut config);
    let color = bindings.prepare_color(&mut config, &logger);
    let encoder = registry.start_with_hooks(
        config,
        network.manage_request(|_| {}),
        EncoderSelection::Require("software".into()),
        move |ctx| bindings.picture_encoder(ctx, color),
    )?;
    encoder.activate(network.manage_session(|_| {}))?;
    crate::encoder::check_keyframe(&encoder, |_| {
        sequence += 1;
        Ok(Some(EncoderFrame::Cpu(CpuFrame {
            width: 320,
            height: 180,
            format: PixelFormat::Rgba8,
            color: Some(ColorInfo {
                space: ColorSpace::Srgb,
                range: ColorRange::Full,
                hdr: None,
            }),
            sequence,
            timestamp_ns: sequence * 16_666_667,
            bytes: picture(),
            planes: vec![CpuPlane {
                offset: 0,
                stride: 320 * 4,
            }],
        })))
    })
}

// For a headless Windows lab without ffmpeg.exe, retain the elementary streams
// in a new test directory for independent decoding on the controller.
fn check_tinted_keyframe(
    bindings: Bindings,
    network: &streaming_host_services::NetworkHost,
    root: &std::path::Path,
    index: usize,
) -> Result<(), crate::Error> {
    let bytes = encode_keyframe(bindings, network)?;
    let export = std::env::var_os("VIBESHINE_TEST_EXPORT_KEYFRAMES").map(std::path::PathBuf::from);
    let path = export
        .as_deref()
        .unwrap_or(root)
        .join(format!("frame-{index}.h264"));
    {
        use std::io::Write;
        let mut out = std::fs::File::create_new(&path)?;
        out.write_all(&bytes)?;
    }
    if export.is_none() {
        let decoded = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-xerror", "-i"])
            .arg(&path)
            .args(["-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
            .output()?;
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        assert_eq!(decoded.stdout.len(), 320 * 180 * 3);
        assert!(
            decoded
                .stdout
                .as_chunks::<3>()
                .0
                .iter()
                .all(|&[r, g, b]| r.abs_diff(128) <= 6 && g <= 6 && b <= 6)
        );
    }
    Ok(())
}

#[test]
fn a_busy_retry_reuses_the_already_transformed_frame() {
    let (video, submissions) = crate::encoder::test_busy_encoder(|ctx| {
        Bindings::default().picture_encoder(ctx, Some(tint()))
    });
    let mut frame = Some(EncoderFrame::Cpu(CpuFrame {
        width: 16,
        height: 16,
        format: PixelFormat::Rgba8,
        color: None,
        sequence: 7,
        timestamp_ns: 125,
        bytes: [0, 0, 0, 255].repeat(16 * 16),
        planes: vec![CpuPlane {
            offset: 0,
            stride: 64,
        }],
    }));
    let output = crate::encoder::check_keyframe(&video, |_| Ok(frame.take())).unwrap();
    assert_eq!((output[0].sequence, output[0].timestamp_ns), (7, 125));
    assert_eq!(*submissions.lock().unwrap(), [[128, 0, 0, 255]; 2]);
}

#[test]
fn cooperative_encoder_and_launch_hints_keep_their_scope() {
    use streaming_host_sdk::{
        cooperative::Binding,
        encoder::AccessUnit,
        participation::{HostHooks, Region, Setting},
        session::processing::LaunchPlan,
    };
    let mut hooks = HostHooks::default();
    hooks
        .encoder_configure
        .suggest(Binding::new("latency").only(Setting::LowLatency), |_, _| {
            Some(false)
        })
        .unwrap();
    hooks
        .encoder_configure
        .suggest(
            Binding::new("refresh").only(Setting::IntraRefresh),
            |_, _| Some(true),
        )
        .unwrap();
    for (id, x) in [("inside", 0), ("outside", u32::MAX)] {
        hooks
            .encoder_roi
            .contribute(Binding::new(id), move |_, _| {
                Some(Region {
                    x,
                    y: 0,
                    width: 1,
                    height: 1,
                    qp_delta: -2,
                })
            })
            .unwrap();
    }
    let (tx, rx) = mpsc::channel();
    hooks
        .encoder_observe
        .observe(Binding::new("monitor").only(42), 2, move |_, unit| {
            tx.send(unit.bytes).unwrap()
        })
        .unwrap();
    let invalid = hooks
        .application_launch_transform
        .transform(Binding::new("a"), |_, plan| {
            LaunchPlan::new(43, plan.generation(), true, true)
        })
        .unwrap();
    let valid = hooks
        .application_launch_transform
        .transform(Binding::new("b"), |id, plan| {
            LaunchPlan::new(*id, plan.generation(), true, false)
        })
        .unwrap();
    let mut ext = Extensions::default();
    let hooks = Arc::new(hooks);
    ext.listeners.cooperative = Some(hooks.clone());
    let start = |resume| {
        ext.begin(
            config(),
            &settings(),
            42,
            resume,
            Instant::now() + Duration::from_secs(2),
        )
    };
    let (bindings, mut watch) = start(None);
    let info = bindings.bound.as_ref().unwrap().info;
    let mut cfg = video(FrameKind::Cpu(PixelFormat::Rgba8));
    bindings.configure_encoder(&mut cfg);
    assert!(cfg.intra_refresh && !cfg.low_latency);
    assert_eq!(hooks.regions(info, &input(PixelFormat::Rgba8)).len(), 1);
    let scope = ProviderScope::new(Logger::stderr("test"));
    let mut encoder = bindings.encoder(&scope.context());
    let output = encoder
        .run(
            input(PixelFormat::Rgba8),
            &mut Decision::default(),
            streaming_host_sdk::stream::frame_observation,
            |_, d| {
                d.fulfill(Ok(Some(vec![AccessUnit {
                    bytes: vec![1, 2],
                    sequence: 91,
                    timestamp_ns: 12345,
                    keyframe: true,
                    after_reference_invalidation: false,
                    pyrowave: None,
                }])))
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(output[0].bytes, [1, 2]);
    assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), 2);
    let plan = bindings.launch_plan().unwrap();
    let value = plan.current().unwrap();
    assert!(value.keep_visible() && !value.disable_renderer_vsync() && value.matches(&info));
    assert_eq!(invalid.failures(), 1);
    valid.revoke();
    assert!(!plan.current().unwrap().keep_visible());
    let (resumed, _) = start(Some(info.session_id));
    assert!(resumed.launch_plan().is_none());
    watch.pause();
    assert!(plan.current().is_none());
}
