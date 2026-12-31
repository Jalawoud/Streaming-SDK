//! Compare first coded pictures and the isolated worker's private report.
//! Every image is generated in memory. No desktop or device is opened.
use super::*;
use rusqlite::OptionalExtension;
use streaming_host_sdk::{
    cooperative::Binding,
    encoder::AccessUnit,
    participation::{HostHooks, Region, Setting},
    session::{
        CaptureFrame,
        processing::{CaptureObservation, CaptureStatus, EncoderObservation},
    },
};

fn fixture(grants: &[&str]) -> Signed {
    Signed::from_example(
        Example {
            variable: "VIBESHINE_TEST_ENCODER_POLICY",
            id: "example.encoder-policy",
            manifest: include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../host/examples/encoder_policy.manifest.json"
            )),
            graph: include_str!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../../host/examples/encoder_policy.json"
            )),
        },
        grants,
        &[42],
        0,
        None,
        &[],
    )
}

fn begin(extensions: &Extensions, app: u32, retained: Option<u64>) -> (Bindings, Watch) {
    let mut stream = config();
    stream.mode = Mode::parse("320x180x60").unwrap();
    stream.bitrate_bps = 4_000_000;
    extensions.begin(
        stream,
        &settings(),
        app,
        retained,
        Instant::now() + Duration::from_secs(2),
    )
}

fn encode(bindings: &Bindings, sequence: u64) -> AccessUnit {
    let network = NetworkHost::new(
        Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap())),
        Arc::new(StderrEmergencyLog),
    );
    let mut units =
        super::super::frame_plan::encode_sample(bindings.clone(), &network, sequence, || {
            (0..320 * 180)
                .flat_map(|i| {
                    let x = i % 320;
                    let y = i / 320;
                    let luma = ((3 * x + 17 * y + i / 13 + 37) & 255) as u8;
                    [luma, luma, luma, 255]
                })
                .collect()
        })
        .unwrap();
    let unit = units.remove(0);
    assert!(unit.keyframe && !unit.bytes.is_empty());
    unit
}

fn linked() -> (Bindings, Watch) {
    let mut hooks = HostHooks::default();
    hooks
        .encoder_configure
        .suggest(Binding::new("latency").only(Setting::LowLatency), |_, _| {
            Some(false)
        })
        .unwrap();
    hooks
        .encoder_roi
        .contribute(Binding::new("focus").only(42), |_, _| {
            Some(Region {
                x: 0,
                y: 0,
                width: 96,
                height: 48,
                qp_delta: -3,
            })
        })
        .unwrap();
    let mut extensions = Extensions::default();
    extensions.listeners.cooperative = Some(Arc::new(hooks));
    begin(&extensions, 42, None)
}

fn report(s: &Signed) -> Option<EncoderObservation> {
    metadata(s, "last-keyframe")
}

pub(super) fn metadata<T: serde::de::DeserializeOwned>(s: &Signed, key: &str) -> Option<T> {
    rusqlite::Connection::open_with_flags(&s._db.0, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row(
            "SELECT value FROM module_records WHERE owner=?1 AND key=?2",
            [s.review.owner.as_str(), key],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()
        .unwrap()
        .map(|bytes| serde_json::from_slice(&bytes).unwrap())
}

fn check_report(s: &Signed, bindings: &Bindings, unit: &AccessUnit) {
    let until = Instant::now() + Duration::from_secs(3);
    let expected = bindings.bound.as_ref().unwrap().info;
    loop {
        if let Some(observed) = report(s)
            && observed.stream == expected
        {
            assert_eq!(observed.unit.sequence, unit.sequence);
            assert_eq!(observed.unit.timestamp_ns, unit.timestamp_ns);
            assert_eq!(observed.unit.bytes, unit.bytes.len());
            assert_eq!(observed.unit.keyframe, unit.keyframe);
            return;
        }
        assert!(
            Instant::now() < until,
            "no matching report from isolated encoder observer"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn verify_coded_effect(baseline: &AccessUnit, approved: &AccessUnit) {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let files = [("baseline", baseline), ("approved", approved)];
    if let Some(export) = std::env::var_os("VIBESHINE_TEST_EXPORT_KEYFRAMES") {
        for (name, unit) in files {
            let path = PathBuf::from(&export).join(format!("encoder-policy-{name}.h264"));
            fs::File::create_new(path)
                .unwrap()
                .write_all(&unit.bytes)
                .unwrap();
        }
        return;
    }
    let [plain, changed] = files.map(|(_, unit)| {
        let mut decoder = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-xerror",
                "-f",
                "h264",
                "-i",
                "-",
                "-frames:v",
                "1",
                "-pix_fmt",
                "gray",
                "-f",
                "rawvideo",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        decoder
            .stdin
            .take()
            .unwrap()
            .write_all(&unit.bytes)
            .unwrap();
        let output = decoder.wait_with_output().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout.len(), 320 * 180);
        output.stdout
    });
    let pixels = (0..48)
        .flat_map(|y| y * 320..y * 320 + 96)
        .filter(|&index| plain[index] != changed[index])
        .count();
    assert!(
        pixels > 0,
        "the changed bitstream must affect decoded pixels in the approved region"
    );
    println!("Decoded encoder-policy region: {pixels} of 4608 luma samples changed.");
}

#[test]
#[ignore = "requires the independently built encoder_policy worker and libx264"]
fn signed_encoder_authority_survives_delayed_private_storage() {
    let s = fixture(&["encoder_plan", "encoder_observe"]);
    let ext = &s.pairing.extensions;
    let (first, watch) = begin(ext, 42, None);
    let session = watch.session_id().unwrap();

    // Hold the writer on this fixture's private database for longer than the
    // callback budget. The observer must acknowledge the metadata without
    // waiting for durable storage, then process another PLAY on the same graph.
    let mut db = rusqlite::Connection::open(&s._db.0).unwrap();
    let writer = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let unit = encode(&first, 0);
    std::thread::sleep(Duration::from_millis(160));
    assert!(report(&s).is_none());
    drop(writer);
    check_report(&s, &first, &unit);

    drop(watch);
    let (resumed, _watch) = begin(ext, 42, Some(session));
    let next = encode(&resumed, 200);
    check_report(&s, &resumed, &next);
    println!("PASS deferred private storage and fresh encoder report after resume");
}

#[test]
#[ignore = "requires the independently built encoder_policy worker and libx264"]
fn signed_encoder_authority_independent_reports_and_live_withdrawal() {
    let baseline = encode(&Bindings::default(), 0);
    let (trusted, _watch) = linked();
    let expected = encode(&trusted, 0);
    assert!(
        baseline.bytes != expected.bytes,
        "the reference region must change the H.264 picture"
    );
    for grants in [
        &[][..],
        &["encoder_plan"][..],
        &["encoder_observe"][..],
        &["encoder_plan", "encoder_observe"][..],
    ] {
        let s = fixture(grants);
        let ext = &s.pairing.extensions;
        let (other, _other_watch) = begin(ext, 43, None);
        assert!(encode(&other, 0).bytes == baseline.bytes);
        assert!(report(&s).is_none());
        let (bindings, watch) = begin(ext, 42, None);
        let session = watch.session_id().unwrap();
        let plan = bindings
            .bound
            .as_ref()
            .unwrap()
            .processing
            .encoder
            .as_ref()
            .and_then(Leased::current);
        assert_eq!(plan.is_some(), grants.contains(&"encoder_plan"));
        if let Some(plan) = plan {
            assert_eq!(plan.low_latency, Some(false));
            assert_eq!(plan.intra_refresh, Some(false));
            assert_eq!(plan.region.unwrap().qp_delta, -3);
        }
        let unit = encode(&bindings, 0);
        let reference = if plan.is_some() { &expected } else { &baseline };
        assert!(unit.bytes == reference.bytes);
        let observes = grants.contains(&"encoder_observe");
        if observes {
            check_report(&s, &bindings, &unit);
        } else {
            assert!(report(&s).is_none());
        }
        let isolation = permissions::list(&s.pairing.host.database)
            .unwrap()
            .into_iter()
            .find(|r| r.owner == s.review.owner)
            .unwrap()
            .isolation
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
        if grants.len() == 2 {
            verify_coded_effect(&baseline, &unit);
            println!(
                "Verified signed encoder hints and matching metadata with {}. Coded bytes changed from {} to {}.",
                isolation.backend,
                baseline.bytes.len(),
                unit.bytes.len()
            );
        }
        let before = report(&s);
        drop(watch);
        assert!(encode(&bindings, 100).bytes == baseline.bytes);
        let (resumed, _resumed_watch) = begin(ext, 42, Some(session));
        assert_eq!(report(&s), before);
        let unit = encode(&resumed, 200);
        if observes {
            check_report(&s, &resumed, &unit);
        }
        let before = report(&s);
        s.revoke();
        assert!(encode(&resumed, 300).bytes == baseline.bytes);
        // Exceed the queue age. The worker must not receive a stale report.
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(report(&s), before);
    }
}

#[cfg(target_os = "linux")]
fn frame() -> CaptureFrame {
    use streaming_host_sdk::stream::dmabuf::{DmaBufFrame, DmaBufPlane, FrameColor};
    // A sentinel descriptor in place of a device allocation. The observer
    // cannot read, import or export this descriptor.
    let (reader, _writer) = std::io::pipe().unwrap();
    DmaBufFrame {
        width: 320,
        height: 180,
        fourcc: u32::from_le_bytes(*b"AB24"),
        modifier: 0,
        sequence: 91,
        timestamp_ns: 12345,
        color: FrameColor::Srgb,
        gamma_lut: None,
        planes: vec![DmaBufPlane {
            dma_buf: reader.into(),
            acquire_fence: None,
            pitch: 1280,
            offset: 0,
        }],
    }
}

#[cfg(windows)]
fn frame() -> CaptureFrame {
    use streaming_host_sdk::encoder::{CpuFrame, CpuPlane, EncoderFrame, PixelFormat};
    EncoderFrame::Cpu(CpuFrame {
        width: 320,
        height: 180,
        format: PixelFormat::Rgba8,
        color: None,
        sequence: 91,
        timestamp_ns: 12345,
        bytes: vec![17; 320 * 180 * 4],
        planes: vec![CpuPlane {
            offset: 0,
            stride: 1280,
        }],
    })
}

fn capture(bindings: &Bindings, failed: bool) {
    let scope = ProviderScope::new(Logger::stderr("test"));
    let mut hooks = bindings.capture(&scope.context());
    let mut decision = Decision::default();
    assert!(
        hooks
            .run((), &mut decision, Result::is_ok, |(), d| d
                .fulfill(Ok(None)))
            .unwrap()
            .is_none()
    );
    if failed {
        assert!(
            hooks
                .run((), &mut decision, Result::is_ok, |(), d| d
                    .fulfill(Err("private error".into())))
                .is_err()
        );
    }
    let mut original = Some(frame());
    #[cfg(target_os = "linux")]
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "linux")]
    let id = original.as_ref().unwrap().planes[0].dma_buf.as_raw_fd();
    let returned = hooks
        .run((), &mut decision, Result::is_ok, |(), d| {
            d.fulfill(Ok(original.take()))
        })
        .unwrap()
        .unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(id, returned.planes[0].dma_buf.as_raw_fd());
    #[cfg(windows)]
    {
        let streaming_host_sdk::encoder::EncoderFrame::Cpu(cpu) = returned else {
            panic!()
        };
        assert_eq!(cpu.bytes, vec![17; 320 * 180 * 4]);
    }
}

fn check_capture(s: &Signed, bindings: &Bindings, failed: bool) {
    let until = Instant::now() + Duration::from_secs(3);
    let stream = bindings.bound.as_ref().unwrap().info;
    loop {
        if let Some(report) = metadata::<CaptureObservation>(s, "last-capture")
            && report.stream == stream
        {
            assert_eq!(report.attempt, if failed { 3 } else { 2 });
            assert_eq!(
                report.status,
                CaptureStatus::Frame {
                    width: 320,
                    height: 180,
                    sequence: 91,
                    timestamp_ns: 12345
                }
            );
            assert_eq!(
                metadata(s, "last-idle"),
                Some(CaptureObservation {
                    stream,
                    attempt: 1,
                    status: CaptureStatus::Idle
                })
            );
            if failed {
                assert_eq!(
                    metadata(s, "last-failure"),
                    Some(CaptureObservation {
                        stream,
                        attempt: 2,
                        status: CaptureStatus::Failed
                    })
                );
            }
            return;
        }
        assert!(Instant::now() < until, "no matching capture report");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore = "requires the independently built encoder_policy worker"]
fn signed_capture_metadata_tracks_only_live_play_source_and_revocation() {
    for grants in [&[][..], &["encoder_observe"][..], &["capture_observe"][..]] {
        let s = fixture(grants);
        let ext = &s.pairing.extensions;
        let (other, _other_watch) = begin(ext, 43, None);
        capture(&other, true);
        let (bindings, watch) = begin(ext, 42, None);
        let session = watch.session_id().unwrap();
        capture(&bindings, false);
        if grants.contains(&"capture_observe") {
            check_capture(&s, &bindings, false);
        } else {
            std::thread::sleep(Duration::from_millis(100));
            assert!(metadata::<CaptureObservation>(&s, "last-capture").is_none());
        }
        assert!(metadata::<CaptureObservation>(&s, "last-failure").is_none());
        assert!(report(&s).is_none());
        drop(watch);
        capture(&bindings, true);
        let (resumed, _resumed_watch) = begin(ext, 42, Some(session));
        capture(&resumed, false);
        if grants.contains(&"capture_observe") {
            check_capture(&s, &resumed, false);
        }
        s.revoke();
        capture(&resumed, true);
        std::thread::sleep(Duration::from_millis(100));
        assert!(metadata::<CaptureObservation>(&s, "last-failure").is_none());
    }
    // Verify provider errors can be reported while live, without the reason.
    let s = fixture(&["capture_observe"]);
    let (bindings, _watch) = begin(&s.pairing.extensions, 42, None);
    capture(&bindings, true);
    check_capture(&s, &bindings, true);
}
