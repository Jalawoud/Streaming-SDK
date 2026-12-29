//! Exercise the actual host hook stack, native dispatch and borrowed buffers.
//! No capture devices or session credentials are required.
use std::{
    io,
    num::NonZeroUsize,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use streaming_host_sdk::{
    audio::{AudioHooks, AudioPacket},
    encoder::{
        AccessUnit, BitDepth, Chroma, Codec, CpuFrame, CpuPlane, EncoderFrame, EncoderHooks,
        NativeFormat, NativeFrame, NativeResource, NativeSync, PixelFormat,
    },
    lifecycle::{ProviderScope, ResourceReuse},
    logging::{self, FailureAction, Logger, Warning},
    outcome::{self, Decision},
    session::{StreamHooks, StreamInfo},
};
use streaming_portable_session::{
    bindings::{
        self, Completion, Diagnostic, Error, Host, Media, Outcome, Plugin, RawFormat, Reply,
        Status, Stream,
    },
    media::Observers,
};

fn stream() -> StreamInfo {
    StreamInfo {
        session_id: 33,
        generation: 81,
        resuming: true,
        app_id: 3,
        width: 1920,
        height: 1080,
        fps: 120,
        bitrate_bps: 20_000_000,
        codec: Codec::Hevc,
        bit_depth: BitDepth::Ten,
        chroma: Chroma::Yuv420,
        hdr_requested: true,
        audio: true,
        audio_duration_ms: 5,
        controller: false,
        haptics_pcm: false,
    }
}

fn video() -> EncoderFrame {
    EncoderFrame::Cpu(CpuFrame {
        width: 3,
        height: 3,
        format: PixelFormat::Nv12,
        color: None,
        sequence: 17,
        timestamp_ns: 101,
        bytes: (0..40).collect(),
        planes: vec![
            CpuPlane {
                offset: 3,
                stride: 5,
            },
            CpuPlane {
                offset: 21,
                stride: 7,
            },
        ],
    })
}

fn unit(sequence: u64) -> AccessUnit {
    AccessUnit {
        bytes: vec![5, 6, 7],
        sequence,
        timestamp_ns: 100 + sequence,
        keyframe: sequence == 17,
        after_reference_invalidation: sequence == 18,
        pyrowave: None,
    }
}

fn packet() -> AudioPacket {
    AudioPacket {
        sequence: 24,
        data: vec![77, 78],
    }
}

fn render(
    hooks: &mut EncoderHooks,
    frame: EncoderFrame,
    units: Vec<AccessUnit>,
) -> Vec<AccessUnit> {
    let mut decision = Decision::default();
    let mut out = Some(units);
    let result = hooks
        .run(
            frame,
            &mut decision,
            |r| r.as_ref().ok().map(Option::is_some),
            |_, d| d.fulfill(Ok(out.take())),
        )
        .unwrap()
        .unwrap();
    assert!(out.is_none());
    assert_eq!(decision, Decision::fulfilled());
    result
}

fn play(hooks: &mut AudioHooks) -> AudioPacket {
    let mut decision = Decision::default();
    let result = hooks
        .run(
            Duration::ZERO,
            &mut decision,
            |r| r.as_ref().ok().map(Option::is_some),
            |_, d| d.fulfill(Ok(Some(packet()))),
        )
        .unwrap()
        .unwrap();
    assert_eq!(decision, Decision::fulfilled());
    assert_eq!(result.data, [77, 78]);
    result
}

fn scope() -> (ProviderScope, mpsc::Receiver<Warning>) {
    let (send, receive) = mpsc::channel();
    let logger = Logger::with_diagnostics(move |diagnostic| {
        if let logging::Diagnostic::Warning(warning) = diagnostic {
            let _ = send.send(warning.clone());
        }
        // A failed sink must not lose the original operation, skip another
        // source or interrupt the remaining cleanup steps.
        Err(io::ErrorKind::BrokenPipe.into())
    });
    (ProviderScope::new(logger), receive)
}

struct Probe<F>(Arc<F>);

impl<F> Plugin for Probe<F>
where
    F: Fn(&Stream, Media<'_>) -> Reply<()> + Send + Sync + 'static,
{
    const OBSERVE_MEDIA: bool = true;
    fn observe(&mut self, info: &Stream, media: Media<'_>) -> Reply<()> {
        (self.0)(info, media)
    }
}

fn inspect(f: impl Fn(&Stream, Media<'_>) -> Reply<()> + Send + Sync + 'static) -> Observers {
    let callback = Arc::new(f);
    Observers::new(move || Host::attach(Probe(callback.clone())))
}

#[cfg(feature = "media-worker")]
#[test]
fn isolated_observer_checks_explanations_before_reducing_to_a_receipt() {
    use streaming_host_sdk::session::media_copy::{Layout, Receipt, Sample};
    use streaming_portable_session::isolated;

    let report = || Diagnostic::new("Observer detail", "Lower precision").with_audit_id(94);
    for (outcome, expected) in [
        (Outcome::Fallback(report()), Receipt::Fallback),
        (Outcome::Degraded(report()), Receipt::Degraded),
        (
            Outcome::Degraded(Diagnostic::new("", "Missing explanation")),
            Receipt::Failed,
        ),
        (Outcome::Fulfilled, Receipt::Fulfilled),
    ] {
        let mut host = Host::attach(Probe(Arc::new(move |_: &Stream, view: Media<'_>| {
            let Media::Opus { data, sequence, .. } = view else {
                panic!("expected an Opus packet");
            };
            assert_eq!((sequence, data), (24, &[77, 78][..]));
            Ok(Completion {
                value: (),
                outcome: outcome.clone(),
            })
        })))
        .unwrap();
        let sample = Sample {
            sequence: 24,
            timestamp_ns: 0,
            layout: Layout::Opus,
        };
        assert_eq!(
            isolated::observe(&mut host, &stream(), sample, &[77, 78]),
            expected
        );
        assert_eq!(host.close().unwrap().outcome, Outcome::Fulfilled);
    }
}

#[test]
fn no_factory_or_data_access_without_the_specific_grant_and_live_source() {
    let opened = Arc::new(AtomicUsize::new(0));
    let count = opened.clone();
    let observers = Observers::new(move || {
        count.fetch_add(1, Ordering::Relaxed);
        Err(Error::new(
            Status::Unavailable,
            "Test factory unavailable",
            "No observation",
        )
        .with_audit_id(39))
    });
    let (mut scope, warnings) = scope();
    let mut hooks = EncoderHooks::default();
    let mut audio = AudioHooks::default();
    let ctx = scope.context();
    observers.encoder(&stream(), &ctx, &mut hooks);
    observers.audio(&stream(), &ctx, &mut audio);
    let observers = observers.opus();
    observers.audio(
        &StreamInfo {
            audio: false,
            ..stream()
        },
        &ctx,
        &mut audio,
    );
    assert_eq!(opened.load(Ordering::Relaxed), 0);
    assert!(warnings.try_recv().is_err());
    observers.audio(&stream(), &ctx, &mut audio);
    let warning = warnings.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(
        (warning.operation.as_str(), warning.audit_id),
        ("media.opus", Some(39))
    );
    assert!(audio.is_empty() && hooks.is_empty());
    scope.finish();
    observers.audio(&stream(), &ctx, &mut audio);
    assert_eq!(opened.load(Ordering::Relaxed), 1);
    assert!(
        warnings
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .reason
            .contains("retiring")
    );
}

#[test]
fn raw_coded_and_opus_use_original_storage_and_preserve_provider_decisions() {
    let frame = video();
    let EncoderFrame::Cpu(input) = &frame else {
        unreachable!()
    };
    let raw = input.bytes.as_ptr() as usize;
    let units = vec![unit(17), unit(18)];
    let coded = [
        units[0].bytes.as_ptr() as usize,
        units[1].bytes.as_ptr() as usize,
    ];
    let original = packet();
    let audio = original.data.as_ptr() as usize;
    let (tx, rx) = mpsc::channel();
    let observers = inspect(move |info, view| {
        assert_eq!((info.session_id, info.generation), (33, 81));
        assert!(info.resuming && info.hdr_requested);
        match view {
            Media::RawVideo {
                planes,
                format,
                sequence,
                timestamp_ns,
                width,
                height,
            } => {
                assert_eq!((width, height, sequence, timestamp_ns), (3, 3, 17, 101));
                assert_eq!(format, RawFormat::Cpu(bindings::PixelFormat::Nv12));
                assert_eq!(planes.len(), 2);
                let y = planes[0];
                let uv = planes[1];
                assert_eq!(
                    (y.data().as_ptr() as usize, y.data().len(), y.stride()),
                    (raw + 3, 13, 5)
                );
                assert_eq!(
                    (uv.data().as_ptr() as usize, uv.data().len(), uv.stride()),
                    (raw + 21, 11, 7)
                );
                tx.send(0).unwrap();
            }
            Media::CodedVideo {
                sequence,
                timestamp_ns,
                codec,
                keyframe,
                after_invalidation,
                data,
            } => {
                assert_eq!(codec, bindings::Codec::Hevc);
                assert_eq!(timestamp_ns, sequence + 100);
                assert_eq!(
                    (keyframe, after_invalidation),
                    (sequence == 17, sequence == 18)
                );
                assert_eq!(data.as_ptr() as usize, coded[sequence as usize - 17]);
                tx.send(sequence).unwrap();
            }
            Media::Opus {
                sequence,
                timestamp_ns,
                data,
            } => {
                assert_eq!(
                    (sequence, timestamp_ns, data.as_ptr() as usize),
                    (24, 0, audio)
                );
                tx.send(sequence).unwrap();
            }
        }
        Ok(Completion::fulfilled(()))
    })
    .raw_video()
    .coded_video()
    .opus();
    let (mut scope, warnings) = scope();
    let mut encoder = EncoderHooks::default();
    let mut opus = AudioHooks::default();
    observers.encoder(&stream(), &scope.context(), &mut encoder);
    observers.audio(&stream(), &scope.context(), &mut opus);
    assert_eq!(encoder.len(), 2);
    let output = render(&mut encoder, frame, units);
    for (unit, ptr) in output.iter().zip(coded) {
        assert_eq!(unit.bytes.as_ptr() as usize, ptr);
        assert_eq!(unit.bytes, [5, 6, 7]);
    }
    let mut out = Some(original);
    let mut decision = Decision::default();
    let original_decision = Decision::with_explanation(
        Warning::new(
            "Audio source changed",
            "Test source",
            "Alternate source used",
        )
        .for_operation("audio.next", FailureAction::UseFallback)
        .with_audit_id(12),
    );
    let result = opus
        .run(
            Duration::ZERO,
            &mut decision,
            |r| r.as_ref().ok().map(Option::is_some),
            |_, d| {
                *d = original_decision.clone();
                Ok(out.take())
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(result.data.as_ptr() as usize, audio);
    assert_eq!(decision, original_decision);
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), [0, 17, 18, 24]);
    scope.finish();
    play(&mut opus);
    assert!(rx.try_recv().is_err());
    assert!(warnings.try_recv().is_err());
}

#[test]
fn idle_and_failed_encoded_outputs_do_not_dispatch_and_recovery_is_observable() {
    let (tx, rx) = mpsc::channel();
    let observer = inspect(move |_, _| {
        tx.send(()).unwrap();
        Ok(Completion::fulfilled(()))
    })
    .coded_video();
    let (scope, warnings) = scope();
    let mut hooks = EncoderHooks::default();
    observer.encoder(&stream(), &scope.context(), &mut hooks);
    for fail in [true, false] {
        let mut decision = Decision::default();
        let result = hooks.run(
            video(),
            &mut decision,
            |r| r.as_ref().ok().map(Option::is_some),
            |_, d| {
                if fail {
                    *d = Decision::with_explanation(
                        Warning::new("Encode failed", "Backend unavailable", "No picture")
                            .for_operation("encode", FailureAction::FailOperation)
                            .with_audit_id(104),
                    );
                    Err("encoder unavailable".into())
                } else {
                    d.fulfill(Ok(None))
                }
            },
        );
        decision.check_result(!fail).unwrap();
        if fail {
            assert_eq!(result.unwrap_err().to_string(), "encoder unavailable");
            assert_eq!(decision.explanation().unwrap().audit_id, Some(104));
        } else {
            assert!(result.unwrap().is_none());
        }
    }
    assert!(render(&mut hooks, video(), vec![]).is_empty());
    assert!(rx.try_recv().is_err());
    assert_eq!(render(&mut hooks, video(), vec![unit(17)]).len(), 1);
    assert_eq!(rx.try_iter().count(), 1);
    assert!(warnings.try_recv().is_err());
}

#[test]
fn descriptor_lifetime_is_borrowed_and_unsynchronized_or_overlapping_frames_are_never_exposed() {
    struct Lease(Arc<AtomicUsize>);
    impl Drop for Lease {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }
    let released = Arc::new(AtomicUsize::new(0));
    let native = |sync| {
        EncoderFrame::Native(NativeFrame {
            width: 3,
            height: 3,
            format: NativeFormat::D3d11Texture(PixelFormat::P010),
            color: None,
            sequence: 17,
            timestamp_ns: 101,
            subresource_index: 4,
            resource: NativeResource::new(
                NonZeroUsize::new(0x1001).unwrap(),
                sync,
                Lease(released.clone()),
            ),
        })
    };
    let (tx, rx) = mpsc::channel();
    let owner = released.clone();
    let observers = inspect(move |_, media| {
        let Media::RawVideo { planes, format, .. } = media else {
            unreachable!()
        };
        assert_eq!(format, RawFormat::D3d11(bindings::PixelFormat::P010));
        assert_eq!(planes.len(), 1);
        assert_eq!(planes[0].handle(), 0x1001);
        assert_eq!(planes[0].offset(), 4);
        assert!(planes[0].data().is_empty());
        tx.send(owner.load(Ordering::Relaxed)).unwrap();
        Ok(Completion::fulfilled(()))
    })
    .raw_video();
    let (scope, warnings) = scope();
    let mut hooks = EncoderHooks::default();
    observers.encoder(&stream(), &scope.context(), &mut hooks);
    // Synthetic handle only. The test checks forwarding, never OS import.
    render(&mut hooks, native(NativeSync::Ready), vec![unit(17)]);
    assert_eq!(rx.try_recv().unwrap(), 0);
    assert_eq!(released.load(Ordering::Relaxed), 1);
    let keyed = NativeSync::WindowsKeyedMutex {
        acquire_key: 2,
        release_key: 3,
    };
    let fence = NativeSync::WindowsFence {
        shared_handle: NonZeroUsize::new(9).unwrap(),
        value: 4,
    };
    let EncoderFrame::Cpu(mut cpu) = video() else {
        unreachable!()
    };
    cpu.planes[1].offset = 7;
    for (bad, reason) in [
        (native(keyed), "synchronization"),
        (native(fence), "synchronization"),
        (EncoderFrame::Cpu(cpu), "overlap"),
    ] {
        let mut hooks = EncoderHooks::default();
        observers.encoder(&stream(), &scope.context(), &mut hooks);
        assert_eq!(render(&mut hooks, bad, vec![unit(17)]).len(), 1);
        render(&mut hooks, native(NativeSync::Ready), vec![]);
        assert!(
            warnings
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .reason
                .contains(reason)
        );
        assert!(warnings.try_recv().is_err());
        assert!(rx.try_recv().is_err());
    }
    assert_eq!(released.load(Ordering::Relaxed), 6);
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[test]
fn dmabuf_plane_and_acquire_fence_stay_with_the_producer() {
    use std::{fs::File, os::fd::AsRawFd};
    use streaming_host_sdk::stream::dmabuf::{DmaBufFrame, DmaBufPlane, FrameColor};
    // Descriptor identity only. The observer never imports this fake surface.
    let surface = File::open("/dev/null").unwrap();
    let fence = File::open("/dev/null").unwrap();
    let (fd, wait) = (surface.as_raw_fd(), fence.as_raw_fd());
    let frame = EncoderFrame::DmaBuf(DmaBufFrame {
        width: 2,
        height: 2,
        fourcc: 0x34325258,
        modifier: u64::MAX,
        sequence: 11,
        timestamp_ns: 17,
        color: FrameColor::Unknown,
        gamma_lut: None,
        planes: vec![DmaBufPlane {
            dma_buf: surface.into(),
            acquire_fence: Some(fence.into()),
            pitch: 256,
            offset: 17,
        }],
    });
    let (tx, rx) = mpsc::channel();
    let observers = inspect(move |_, media| {
        let Media::RawVideo { planes, format, .. } = media else {
            unreachable!()
        };
        let p = planes[0];
        tx.send((
            format,
            p.handle(),
            p.offset(),
            p.stride(),
            p.acquire_fence(),
        ))
        .unwrap();
        Ok(Completion::fulfilled(()))
    })
    .raw_video();
    let (scope, warnings) = scope();
    let mut hooks = EncoderHooks::default();
    observers.encoder(&stream(), &scope.context(), &mut hooks);
    hooks
        .run(
            frame,
            &mut Decision::default(),
            |_| (),
            |frame, d| {
                let EncoderFrame::DmaBuf(mut frame) = frame else {
                    unreachable!()
                };
                let p = frame.planes.remove(0);
                File::from(p.dma_buf).metadata().unwrap();
                File::from(p.acquire_fence.unwrap()).metadata().unwrap();
                d.fulfill(Ok(None))
            },
        )
        .unwrap();
    assert_eq!(
        rx.try_recv().unwrap(),
        (
            RawFormat::DmaBuf {
                fourcc: 0x34325258,
                modifier: u64::MAX
            },
            fd as u64,
            17,
            256,
            wait
        )
    );
    assert!(warnings.try_recv().is_err());
}

#[test]
fn changed_outcomes_warn_once_and_contract_failure_retires_only_this_observer() {
    let calls = Arc::new(AtomicUsize::new(0));
    let attempts = calls.clone();
    let observers = inspect(move |_, _| {
        let outcome = match attempts.fetch_add(1, Ordering::Relaxed) {
            0 | 1 => Outcome::Fallback(
                Diagnostic::new("Analysis unavailable", "Use cached sample").with_audit_id(24),
            ),
            2 => Outcome::Fallback(Diagnostic::new("", "Missing reason")),
            _ => Outcome::Fulfilled,
        };
        Ok(Completion { value: (), outcome })
    })
    .opus();
    let (mut scope, warnings) = scope();
    let mut hooks = AudioHooks::default();
    observers.audio(&stream(), &scope.context(), &mut hooks);
    for _ in 0..5 {
        play(&mut hooks);
    }
    assert_eq!(calls.load(Ordering::Relaxed), 3);
    let fallback = warnings.recv_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(fallback.action, FailureAction::UseFallback);
    assert_eq!(fallback.audit_id, Some(24));
    let contract = warnings.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(contract.warning.contains("contract"));
    assert!(contract.outcome.contains("reopens"));
    assert!(warnings.try_recv().is_err());
    scope.finish();
    let mut replacement = AudioHooks::default();
    let replacement_scope = ProviderScope::new(Logger::new(|_| Ok(())));
    observers.audio(&stream(), &replacement_scope.context(), &mut replacement);
    play(&mut replacement);
    assert_eq!(calls.load(Ordering::Relaxed), 4);
}

#[test]
fn observer_cleanup_failure_never_fences_an_unrelated_provider() {
    struct Cleanup(Arc<AtomicUsize>);
    impl Plugin for Cleanup {
        const OBSERVE_MEDIA: bool = true;
        fn observe(&mut self, _: &Stream, _: Media<'_>) -> Reply<()> {
            Err(
                Error::new(Status::Unavailable, "No space left", "Recording stopped")
                    .with_audit_id(721),
            )
        }
        fn close(&mut self) -> Reply<()> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(Error::new(
                Status::Failed,
                "Observer release failed",
                "Continue cleanup",
            )
            .with_audit_id(722))
        }
    }
    let count = Arc::new(AtomicUsize::new(0));
    let closes = count.clone();
    let observers = Observers::new(move || Host::attach(Cleanup(closes.clone()))).opus();
    let provider = ResourceReuse::AfterRelease("portable-test-independent-encoder".into());
    let (mut scope, warnings) = scope();
    let ctx = scope.context();
    ctx.reserve(provider.clone()).unwrap();
    let (tx, rx) = mpsc::channel();
    ctx.defer_cleanup(move || {
        tx.send(()).unwrap();
        Ok(())
    });
    let mut hooks = AudioHooks::default();
    observers.audio(&stream(), &ctx, &mut hooks);
    play(&mut hooks);
    play(&mut hooks);
    assert_eq!(count.load(Ordering::Relaxed), 0);
    assert_eq!(
        warnings
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .audit_id,
        Some(721)
    );
    scope.finish();
    scope.finish();
    drop(scope);
    rx.try_recv().unwrap();
    assert_eq!(
        warnings
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .audit_id,
        Some(722)
    );
    assert!(warnings.try_recv().is_err());
    assert_eq!(count.load(Ordering::Relaxed), 1);
    provider.claim(ctx.logger()).unwrap().confirm_release();
}

// Identify a source by its actual sample, never by factory scheduling order.
struct ReleaseProbe {
    generation: usize,
    source: &'static str,
    closing: mpsc::Sender<(usize, &'static str)>,
    hold_coded: Option<Arc<Mutex<mpsc::Receiver<()>>>>,
}

impl Plugin for ReleaseProbe {
    const OBSERVE_MEDIA: bool = true;
    fn observe(&mut self, _: &Stream, media: Media<'_>) -> Reply<()> {
        self.source = match media {
            Media::RawVideo { .. } => "raw",
            Media::CodedVideo { .. } => "coded",
            _ => unreachable!(),
        };
        Ok(Completion::fulfilled(()))
    }

    fn close(&mut self) -> Reply<()> {
        if self.source == "coded"
            && let Some(gate) = &self.hold_coded
        {
            self.closing.send((self.generation, "blocked")).unwrap();
            gate.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            return Err(
                Error::new(Status::Failed, "Late release failed", "Continue cleanup")
                    .with_audit_id(723),
            );
        }
        Ok(Completion::fulfilled(()))
    }
}

impl Drop for ReleaseProbe {
    fn drop(&mut self) {
        let _ = self.closing.send((self.generation, self.source));
    }
}

#[test]
fn stalled_coded_release_leaves_raw_earlier_cleanup_and_reopen_independent() {
    let (unblock, wait) = mpsc::channel();
    let (closing, events) = mpsc::channel();
    let wait = Arc::new(Mutex::new(wait));
    let opens = AtomicUsize::new(0);
    let (log, warnings) = scope();
    let observers = Observers::new(move || {
        let generation = opens.fetch_add(1, Ordering::Relaxed) / 2;
        Host::attach(ReleaseProbe {
            generation,
            source: "unobserved",
            closing: closing.clone(),
            hold_coded: (generation == 0).then(|| wait.clone()),
        })
    })
    .with_logger(log.context().logger())
    .raw_video()
    .coded_video();

    let (sentinel, earlier) = mpsc::channel();
    let start = Instant::now();
    for generation in 0..2 {
        let (mut scope, provider_warnings) = scope();
        let ctx = scope.context();
        let sentinel = sentinel.clone();
        ctx.defer_cleanup(move || {
            sentinel.send(generation).unwrap();
            Ok(())
        });
        let mut hooks = EncoderHooks::default();
        observers.encoder(&stream(), &ctx, &mut hooks);
        assert_eq!(hooks.len(), 2);
        assert_eq!(
            render(&mut hooks, video(), vec![unit(17)])[0].bytes,
            [5, 6, 7]
        );
        scope.finish();
        scope.finish();
        assert_eq!(earlier.try_recv().unwrap(), generation);
        let next = || events.recv_timeout(Duration::from_secs(1)).unwrap();
        let mut retired = [next(), next()];
        retired.sort();
        let coded = if generation == 0 { "blocked" } else { "coded" };
        assert_eq!(retired, [(generation, coded), (generation, "raw")]);
        assert!(provider_warnings.try_recv().is_err());
    }
    // Both generations and older defers progress while the first coded
    // destroy is still held. Allow scheduling headroom around the 250 ms budget.
    let overdue = warnings.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(overdue.operation, "media.coded_video");
    assert!(overdue.reason.contains("250 ms"));
    assert_eq!(overdue.audit_id, None);
    unblock.send(()).unwrap();
    let late = warnings.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(late.operation, "media.coded_video");
    assert_eq!(late.audit_id, Some(723));
    assert_eq!(events.try_recv().unwrap(), (0, "coded"));
    assert!(events.try_recv().is_err());
    assert!(warnings.try_recv().is_err());
}

#[test]
fn both_video_grants_begin_before_the_first_startup_wait_ends() {
    struct Ready;
    impl Plugin for Ready {
        const OBSERVE_MEDIA: bool = true;
        fn observe(&mut self, _: &Stream, _: Media<'_>) -> Reply<()> {
            Ok(Completion::fulfilled(()))
        }
    }
    // Only the second factory can release the first. A serial startup
    // would necessarily time out and install just one hook.
    let (signal, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    let calls = AtomicUsize::new(0);
    let observers = Observers::new(move || {
        if calls.fetch_add(1, Ordering::Relaxed) == 0 {
            wait.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(2))
                .unwrap();
        } else {
            signal.send(()).unwrap();
        }
        Host::attach(Ready)
    })
    .raw_video()
    .coded_video();
    let (scope, warnings) = scope();
    let mut hooks = EncoderHooks::default();
    observers.encoder(&stream(), &scope.context(), &mut hooks);
    assert_eq!(hooks.len(), 2);
    assert_eq!(render(&mut hooks, video(), vec![unit(17)])[0].sequence, 17);
    assert!(warnings.try_recv().is_err());
}

#[test]
fn slow_factory_times_out_without_stranding_the_encoder_or_its_late_instance() {
    let (unblock, wait) = mpsc::channel();
    let (closing, events) = mpsc::channel();
    let wait = Mutex::new(wait);
    let opens = AtomicUsize::new(0);
    let observers = Observers::new(move || {
        let index = opens.fetch_add(1, Ordering::Relaxed);
        if index == 0 {
            wait.lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
        }
        Host::attach(ReleaseProbe {
            generation: index,
            source: "unobserved",
            closing: closing.clone(),
            hold_coded: None,
        })
    })
    .raw_video()
    .coded_video();
    let (mut first, warnings) = scope();
    let mut hooks = EncoderHooks::default();
    let start = Instant::now();
    observers.encoder(&stream(), &first.context(), &mut hooks);
    assert_eq!(hooks.len(), 1);
    assert_eq!(
        render(&mut hooks, video(), vec![unit(17)])[0].bytes,
        [5, 6, 7]
    );
    let overdue = warnings.recv_timeout(Duration::from_secs(1)).unwrap();
    assert!(overdue.reason.contains("deadline"));
    let active = match overdue.operation.as_str() {
        "media.raw_video" => "coded",
        "media.coded_video" => "raw",
        other => panic!("unexpected source {other}"),
    };
    first.finish();
    drop(first);
    let next = || events.recv_timeout(Duration::from_secs(1)).unwrap();
    assert_eq!(next(), (1, active));

    let (mut replacement, replacement_warnings) = scope();
    let mut hooks = EncoderHooks::default();
    observers.encoder(&stream(), &replacement.context(), &mut hooks);
    assert_eq!(hooks.len(), 2);
    assert_eq!(render(&mut hooks, video(), vec![unit(18)])[0].sequence, 18);
    replacement.finish();
    let mut fresh = [next().1, next().1];
    fresh.sort();
    assert_eq!(fresh, ["coded", "raw"]);
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(replacement_warnings.try_recv().is_err());

    // The late factory produces a Host after its scope is gone. It must
    // release it exactly once without exposing any media to that instance.
    unblock.send(()).unwrap();
    assert_eq!(next(), (0, "unobserved"));
    assert!(events.try_recv().is_err());
    assert!(warnings.try_recv().is_err());
}

#[test]
fn missing_media_capability_and_panics_are_local_to_the_source() {
    struct NoMedia;
    impl Plugin for NoMedia {}
    let attempts = AtomicUsize::new(0);
    let observers = Observers::new(move || {
        if attempts.fetch_add(1, Ordering::Relaxed) == 0 {
            panic!("private startup data");
        }
        Host::attach(NoMedia)
    })
    .raw_video()
    .coded_video();
    let (scope, warnings) = scope();
    let mut hooks = EncoderHooks::default();
    observers.encoder(&stream(), &scope.context(), &mut hooks);
    assert!(hooks.is_empty());
    assert_eq!(render(&mut hooks, video(), vec![unit(17)]).len(), 1);
    let mut warnings = [
        warnings.recv_timeout(Duration::from_secs(2)).unwrap(),
        warnings.recv_timeout(Duration::from_secs(2)).unwrap(),
    ];
    warnings.sort_by_key(|record| record.operation.clone());
    assert_eq!(warnings[0].operation, "media.coded_video");
    assert_eq!(warnings[1].operation, "media.raw_video");
    assert!(warnings.iter().all(|w| !w.reason.contains("private")));
    assert!(warnings.iter().any(|w| w.reason.contains("panicked")));
    assert!(
        warnings
            .iter()
            .any(|w| w.reason.contains("no media callback"))
    );
}

#[test]
#[ignore = "Set STREAMING_TEST_PORTABLE_MEDIA to the trusted tests/media_plugin.c library"]
fn dynamic_media_observer_receipts_do_not_change_output() {
    let path = PathBuf::from(std::env::var_os("STREAMING_TEST_PORTABLE_MEDIA").unwrap());
    assert!(path.is_absolute());
    let observers = Observers::new(move || {
        // SAFETY: the test harness supplies the trusted SDK media fixture.
        #[allow(unsafe_code)]
        let library = unsafe { bindings::TrustedLibrary::new(&path) };
        Host::load_trusted(library)
    })
    .raw_video()
    .coded_video()
    .opus();
    let (mut scope, warnings) = scope();
    let mut encoder = EncoderHooks::default();
    let mut audio = AudioHooks::default();
    observers.encoder(&stream(), &scope.context(), &mut encoder);
    observers.audio(&stream(), &scope.context(), &mut audio);
    for _ in 0..2 {
        assert_eq!(
            render(&mut encoder, video(), vec![unit(17)])
                .remove(0)
                .bytes,
            [5, 6, 7]
        );
        play(&mut audio);
    }
    scope.finish();
    let mut receipts = (0..3)
        .map(|_| warnings.recv_timeout(Duration::from_secs(2)).unwrap())
        .collect::<Vec<_>>();
    receipts.sort_by_key(|w| w.audit_id);
    for ((name, id), w) in [
        ("media.raw_video", 1001),
        ("media.coded_video", 1002),
        ("media.opus", 1003),
    ]
    .into_iter()
    .zip(receipts)
    {
        assert_eq!(w.operation, name);
        assert_eq!(w.audit_id, Some(id));
        assert_eq!(w.action, FailureAction::Degrade);
        assert_eq!(w.reason, "Media fixture observed the first sample");
    }
    assert!(warnings.try_recv().is_err());
}

#[test]
fn shared_outcomes_preserve_the_actual_packet_and_its_provider_decision() {
    use outcome::contract::{Effect, InvalidEffects, Scenario, verify_with_invalid_effects};
    let calls = Arc::new(AtomicUsize::new(0));
    let observed = calls.clone();
    let observers = inspect(move |_, media| {
        let Media::Opus { data, .. } = media else {
            unreachable!()
        };
        assert_eq!(data, [77, 78]);
        observed.fetch_add(1, Ordering::Relaxed);
        Ok(Completion::fulfilled(()))
    })
    .opus();
    let (scope, warnings) = scope();
    let mut hooks = AudioHooks::default();
    observers.audio(&stream(), &scope.context(), &mut hooks);
    verify_with_invalid_effects(
        InvalidEffects {
            unanswered: Effect::Delivered,
            unexplained_fallback: Effect::Delivered,
            contradictory_disposition: Effect::Delivered,
        },
        |scenario| {
            let start = calls.load(Ordering::Relaxed);
            let mut decision = Decision::default();
            let result = hooks.run(
                Duration::ZERO,
                &mut decision,
                |r| r.as_ref().ok().map(Option::is_some),
                |_, d| {
                    let failure = || {
                        Decision::with_explanation(
                            Warning::new("Audio unavailable", "Source stopped", "No packet")
                                .for_operation("audio.next", FailureAction::FailOperation),
                        )
                    };
                    match scenario {
                        Scenario::Fulfilled | Scenario::Recovery => *d = Decision::fulfilled(),
                        Scenario::Idle => return d.fulfill(Ok(None)),
                        Scenario::Failed => {
                            *d = failure();
                            return Err(io::ErrorKind::BrokenPipe.into());
                        }
                        Scenario::Unanswered => {}
                        Scenario::ContradictoryDisposition => *d = failure(),
                        Scenario::ExplainedFallback | Scenario::UnexplainedFallback => {
                            let reason = if scenario == Scenario::ExplainedFallback {
                                "Source absent"
                            } else {
                                ""
                            };
                            *d = Decision::with_explanation(
                                Warning::new("Alternate audio", reason, "Use second source")
                                    .for_operation("audio.next", FailureAction::UseFallback)
                                    .with_audit_id(99),
                            );
                        }
                    }
                    Ok(Some(packet()))
                },
            );
            let violation = decision.check_result(result.is_ok()).is_err();
            let effect = match result {
                Err(e) => {
                    assert_eq!(e.kind(), io::ErrorKind::BrokenPipe);
                    Effect::Failed
                }
                Ok(None) => Effect::Idle,
                Ok(Some(packet)) => {
                    assert_eq!(packet.sequence, 24);
                    assert_eq!(packet.data, [77, 78]);
                    if !violation && let Some(w) = decision.explanation() {
                        assert_eq!(w.audit_id, Some(99));
                        Effect::Fallback
                    } else {
                        Effect::Delivered
                    }
                }
            };
            let expected_calls =
                usize::from(matches!(effect, Effect::Delivered | Effect::Fallback));
            assert_eq!(calls.load(Ordering::Relaxed) - start, expected_calls);
            (effect, violation)
        },
    );
    assert!(warnings.try_recv().is_err());
}

#[test]
fn shared_lifecycle_reopens_each_observer_without_changing_audio() {
    use streaming_host_sdk::lifecycle::contract::{Scenario, verify_attempts};
    struct Audit<const READY: bool> {
        scenario: Scenario,
        records: mpsc::Sender<&'static str>,
        release: Arc<Mutex<mpsc::Receiver<()>>>,
    }
    impl<const READY: bool> Plugin for Audit<READY> {
        const OBSERVE_MEDIA: bool = READY;
        fn observe(&mut self, _: &Stream, _: Media<'_>) -> Reply<()> {
            if self.scenario.operation_fails() {
                return Err(Error::new(
                    Status::Failed,
                    "Test operation failed",
                    "Audio continues",
                ));
            }
            self.records.send("observed").unwrap();
            Ok(Completion::fulfilled(()))
        }
        fn close(&mut self) -> Reply<()> {
            self.records.send("retiring").unwrap();
            if self.scenario.cleanup_stalls() {
                self.release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
            }
            if self.scenario.cleanup_fails() {
                return Err(Error::new(
                    Status::Failed,
                    "Test cleanup failed",
                    "Continue retirement",
                ));
            }
            assert!(!self.scenario.cleanup_panics(), "test cleanup panic");
            Ok(Completion::fulfilled(()))
        }
    }
    verify_attempts(|scenario| {
        let (records, rx) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let task = std::thread::spawn(move || {
            let wait = Arc::new(Mutex::new(wait));
            let observer_tx = records.clone();
            let factory = Observers::new(move || {
                if scenario.preparation_fails() {
                    return Err(Error::new(
                        Status::Unavailable,
                        "Test preparation failed",
                        "No observer",
                    ));
                }
                if scenario.start_fails() {
                    Host::attach(Audit::<false> {
                        scenario,
                        records: observer_tx.clone(),
                        release: wait.clone(),
                    })
                } else {
                    Host::attach(Audit::<true> {
                        scenario,
                        records: observer_tx.clone(),
                        release: wait.clone(),
                    })
                }
            })
            .opus();
            let (mut scope, _warnings) = scope();
            let mut hooks = AudioHooks::default();
            factory.audio(&stream(), &scope.context(), &mut hooks);
            play(&mut hooks);
            records.send("delivered").unwrap();
            scope.finish();
        });
        let next = || rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let first = next();
        let observed = first == "observed";
        let delivery = if observed { next() } else { first };
        if scenario.preparation_fails() {
            assert_eq!(delivery, "delivered");
        } else {
            // An unsupported instance rolls back immediately. Its close
            // can race with the first packet, which must still be delivered.
            let mut events = [delivery, next()];
            if scenario.start_fails() {
                events.sort();
            }
            assert_eq!(events, ["delivered", "retiring"]);
            if scenario.cleanup_stalls() {
                release.send(()).unwrap();
            }
        }
        task.join().unwrap();
        assert!(rx.try_recv().is_err());
        observed
    });
}

#[test]
fn inner_hook_framing_mismatch_never_exposes_mislabeled_video() {
    let (tx, rx) = mpsc::channel();
    let observers = inspect(move |_, view| {
        let Media::CodedVideo { codec, .. } = view else {
            unreachable!()
        };
        tx.send(codec).unwrap();
        Ok(Completion::fulfilled(()))
    })
    .coded_video();
    let (scope, warnings) = scope();
    let mut hooks = EncoderHooks::default();
    let wire = StreamInfo {
        codec: Codec::PyroWave,
        ..stream()
    };
    observers.encoder(&wire, &scope.context(), &mut hooks);
    let mut good = unit(17);
    good.pyrowave = Some(streaming_host_sdk::encoder::PyroWaveFrame {
        critical_bytes: 1,
        detail_fec_percentage: 0,
        frame_wire_budget: 1024,
    });
    let units = render(&mut hooks, video(), vec![good, unit(18)]);
    assert_eq!(units.len(), 2);
    assert_eq!(
        rx.try_iter().collect::<Vec<_>>(),
        [bindings::Codec::PyroWave]
    );
    assert!(
        warnings
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .reason
            .contains("framing")
    );
}

#[test]
fn slow_scoped_logger_does_not_stop_audio_or_retirement() {
    let (started, blocked) = mpsc::channel();
    let (unblock, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    let logger = Logger::with_diagnostics(move |record| {
        if let logging::Diagnostic::Warning(warning) = record {
            started.send(warning.audit_id).unwrap();
            let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(5));
        }
        Ok(())
    });
    let (ack, done) = mpsc::channel();
    let task = std::thread::spawn(move || {
        let observer = inspect(|_, _| {
            Err(Error::new(Status::Failed, "Unavailable", "No report").with_audit_id(147))
        })
        .opus()
        .with_logger(&logger);
        let (mut scope, warnings) = scope();
        let mut hooks = AudioHooks::default();
        observer.audio(&stream(), &scope.context(), &mut hooks);
        for _ in 0..3 {
            play(&mut hooks);
        }
        scope.finish();
        assert!(warnings.try_recv().is_err());
        ack.send(()).unwrap();
    });
    assert_eq!(
        blocked.recv_timeout(Duration::from_secs(2)).unwrap(),
        Some(147)
    );
    done.recv_timeout(Duration::from_secs(2)).unwrap();
    unblock.send(()).unwrap();
    task.join().unwrap();
}
