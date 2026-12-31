//! Signed observer and signed adapter, separate from the trusted reference.
#![cfg(any(target_os = "linux", windows))]
#[path = "media_copy/fixture.rs"]
mod fixture;
#[path = "media_copy/operator.rs"]
mod operator;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use streaming_host_plugins::{
    Error,
    media_observers::{MediaDeployment, MediaObserver},
    sdk::{
        audio::{AudioHooks, AudioPacket},
        encoder::{
            AccessUnit, BitDepth, Chroma, Codec, CpuFrame, CpuPlane, EncoderFrame, EncoderHooks,
            PixelFormat,
        },
        lifecycle::ProviderScope,
        logging::Logger,
        outcome::Decision,
        session::{StreamHooks, StreamInfo},
    },
};

const VIDEO: &[u8] = &[0, 0, 1, 0x26, 0xff, 0x53];
const OPUS: &[u8] = &[0xf8, 0xff, 0xfe];

#[test]
#[ignore = "requires STREAMING_TEST_MEDIA_{HOST,OPERATOR,WORKER,PRODUCT} and native OS isolation"]
fn signed_media_review_cli() -> Result<(), Error> {
    fixture::exercise(operator::verify)
}

fn play() -> StreamInfo {
    StreamInfo {
        session_id: 33,
        generation: 81,
        app_id: 7,
        resuming: true,
        width: 1920,
        height: 1080,
        fps: 120,
        bitrate_bps: 12_000_000,
        codec: Codec::Hevc,
        bit_depth: BitDepth::Eight,
        chroma: Chroma::Yuv420,
        hdr_requested: false,
        audio: true,
        audio_duration_ms: 5,
        controller: false,
        haptics_pcm: false,
    }
}

fn odd() -> CpuFrame {
    CpuFrame {
        width: 3,
        height: 3,
        format: PixelFormat::Nv12,
        color: None,
        sequence: 17,
        timestamp_ns: 117,
        bytes: vec![
            0xa5, 1, 2, 3, 0xa5, 4, 5, 6, 0xa5, 7, 8, 9, 0xa5, 10, 11, 12, 13, 0xa5, 14, 15, 16,
            17, 0xa5,
        ],
        planes: vec![
            CpuPlane {
                offset: 1,
                stride: 4,
            },
            CpuPlane {
                offset: 13,
                stride: 5,
            },
        ],
    }
}

fn full_hd() -> CpuFrame {
    let mut bytes = vec![0x36; 8_294_400];
    for row in 0..1080 {
        bytes[7680 * row] = row as u8;
    }
    CpuFrame {
        width: 1920,
        height: 1080,
        format: PixelFormat::Bgra8,
        color: None,
        sequence: 17,
        timestamp_ns: 117,
        bytes,
        planes: vec![CpuPlane {
            offset: 0,
            stride: 7680,
        }],
    }
}

fn encode(hooks: &mut EncoderHooks, input: CpuFrame, sequence: u64, data: &[u8]) {
    let mut decision = Decision::default();
    let video = AccessUnit {
        sequence,
        timestamp_ns: 100 + sequence,
        bytes: data.into(),
        keyframe: sequence == 17,
        after_reference_invalidation: sequence != 17,
        pyrowave: None,
    };
    let mut units = Some(vec![video]);
    let out = hooks
        .run(
            EncoderFrame::Cpu(input),
            &mut decision,
            |r| r.as_ref().ok().map(Option::is_some),
            |_, d| d.fulfill(Ok(units.take())),
        )
        .unwrap()
        .unwrap();
    assert_eq!(out[0].bytes, data);
    assert_eq!(decision, Decision::fulfilled());
}

fn audio(hooks: &mut AudioHooks, data: &[u8]) {
    let mut decision = Decision::default();
    let packet = hooks
        .run(
            Duration::ZERO,
            &mut decision,
            |r| r.as_ref().ok().map(Option::is_some),
            |_, d| {
                d.fulfill(Ok(Some(AudioPacket {
                    sequence: 24,
                    data: data.into(),
                })))
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(packet.data, data);
    assert_eq!(decision, Decision::fulfilled());
}

fn wait(
    observer: &MediaObserver,
    condition: impl Fn(streaming_host_plugins::media_observers::Metrics) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !condition(observer.metrics()) {
        assert!(
            Instant::now() < deadline,
            "observer timed out: {:?}",
            observer.metrics()
        );
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "requires STREAMING_TEST_MEDIA_WORKER and native OS isolation"]
fn signed_portable_observer() -> Result<(), Error> {
    fixture::exercise(|package| {
        // This test owns synthetic media. The production host supplies the
        // real per-PLAY marker and independently verifies desktop eligibility.
        let source = Arc::new(AtomicBool::new(false));
        let attach = |o: MediaObserver| {
            let live = source.clone();
            o.with_source(move |_| Some(live.clone()), || true)
        };
        let _full = package.approve("raw_video")?;
        // A full-resolution approval is bound to its own reviewed scope.
        // It cannot be replayed as authority for a reduced pixel copy.
        let sampled = package.inspect_divisor("raw_video", 2)?;
        let sampled_review = sampled.summary();
        assert!(sampled_review["one_use_receipt"].is_null());
        assert!(
            sampled_review["observer"]["approved"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            sampled_review["adapter"]["approved"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(package.inspect_divisor("raw_video", 3).is_err());
        // Revoke the full-resolution grants, approve only the sampled scope,
        // and verify that the reverse pairing also requires fresh consent.
        package.revoke("raw_video", "observer")?;
        package.revoke("raw_video", "adapter")?;
        let sampled = attach(package.approve_divisor("raw_video", 2)?);
        let reverse = package.inspect("raw_video")?.summary();
        assert!(reverse["one_use_receipt"].is_null());
        assert!(
            reverse["observer"]["approved"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            reverse["adapter"]["approved"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let raw = attach(package.approve("raw_video")?);
        let video = attach(package.approve("coded_video")?);
        let opus = attach(package.approve("opus")?);
        let mut scope = ProviderScope::new(Logger::stderr("media-test"));
        let ctx = scope.context();
        let mut rgb = EncoderHooks::default();
        let mut sampled_rgb = EncoderHooks::default();
        let mut coded = EncoderHooks::default();
        let mut sound = AudioHooks::default();
        for other in [
            StreamInfo {
                session_id: 1,
                ..play()
            },
            StreamInfo {
                generation: 80,
                ..play()
            },
            StreamInfo {
                app_id: 8,
                ..play()
            },
        ] {
            raw.encoder(&other, &ctx, &mut rgb);
            video.encoder(&other, &ctx, &mut coded);
            opus.audio(&other, &ctx, &mut sound);
        }
        raw.audio(&play(), &ctx, &mut sound);
        video.audio(&play(), &ctx, &mut sound);
        opus.audio(
            &StreamInfo {
                audio: false,
                ..play()
            },
            &ctx,
            &mut sound,
        );
        opus.encoder(&play(), &ctx, &mut rgb);
        assert!(sound.is_empty() && rgb.is_empty() && coded.is_empty());
        raw.encoder(&play(), &ctx, &mut rgb);
        video.encoder(&play(), &ctx, &mut coded);
        opus.audio(&play(), &ctx, &mut sound);
        encode(&mut rgb, odd(), 17, VIDEO);
        audio(&mut sound, OPUS);
        assert_eq!(raw.metrics().copies, 0);
        assert_eq!(opus.metrics().copies, 0);
        source.store(true, Ordering::Release);
        sampled.encoder(&play(), &ctx, &mut sampled_rgb);
        for (name, observer) in [("raw", &raw), ("coded", &video), ("opus", &opus)] {
            wait(observer, |m| m.ready || m.failed);
            assert!(
                observer.metrics().ready,
                "{name} startup failed: {:?}",
                observer.metrics()
            );
        }
        wait(&sampled, |m| m.ready || m.failed);
        assert!(
            sampled.metrics().ready,
            "sampled startup failed: {:?}",
            sampled.metrics()
        );
        encode(&mut rgb, odd(), 17, VIDEO);
        encode(&mut sampled_rgb, odd(), 17, VIDEO);
        wait(&raw, |m| m.delivered == 1);
        assert_eq!(raw.metrics().bytes, 17);
        assert_eq!(raw.metrics().changed, 0);
        wait(&sampled, |m| m.delivered == 1 || m.failed);
        assert!(sampled.metrics().ready && !sampled.metrics().failed);
        assert_eq!(sampled.metrics().bytes, 6);
        assert_eq!(sampled.metrics().changed, 0);
        assert_eq!(video.metrics().copies, 0);
        for _ in 0..96 {
            encode(&mut rgb, odd(), 17, VIDEO);
        }
        assert!(raw.metrics().skipped > 0);
        for i in 1..=48 {
            encode(&mut coded, odd(), 17, VIDEO);
            audio(&mut sound, OPUS);
            wait(&video, |m| m.delivered == i);
            wait(&opus, |m| m.delivered == i);
        }
        assert_eq!(video.metrics().bytes, 48 * VIDEO.len() as u64);
        assert_eq!(opus.metrics().bytes, 48 * OPUS.len() as u64);
        assert_eq!(video.metrics().changed, 0);
        assert_eq!(opus.metrics().changed, 0);
        println!("media_copy source=video {:?}", video.metrics());
        println!("media_copy source=opus {:?}", opus.metrics());
        encode(&mut coded, odd(), 18, VIDEO);
        wait(&video, |m| m.delivered == 49);
        assert_eq!(video.metrics().changed, 1);
        encode(&mut coded, odd(), 19, VIDEO);
        wait(&video, |m| m.delivered == 50);
        assert_eq!(video.metrics().changed, 2);
        // The changed dispositions apply to one observation each. A later
        // fulfilled response must still reach the same observer.
        encode(&mut coded, odd(), 17, VIDEO);
        wait(&video, |m| m.delivered == 51);
        assert_eq!(video.metrics().changed, 2);
        assert_eq!(video.metrics().bytes, 51 * VIDEO.len() as u64);
        assert!(!video.metrics().failed);
        println!("PASS media receipts: degraded, fallback, fulfilled on the same observer");
        let copies = video.metrics().copies;
        encode(&mut coded, odd(), 17, &vec![0; (4 << 20) + 1]);
        assert_eq!(video.metrics().copies, copies);
        thread::sleep(Duration::from_millis(510));
        let prior = raw.metrics();
        encode(&mut rgb, full_hd(), 17, VIDEO);
        wait(&raw, |m| m.delivered == prior.delivered + 1);
        let hd = raw.metrics();
        assert_eq!(hd.bytes - prior.bytes, 8_294_400);
        println!(
            "media_copy source=bgra1080 bytes={} copies={} producer_ns={} acknowledged_ns={} skipped={}",
            hd.bytes - prior.bytes,
            hd.copies - prior.copies,
            hd.copy_ns - prior.copy_ns,
            hd.delivery_ns - prior.delivery_ns,
            hd.skipped
        );

        // A stalled worker can fill two slots at most. The provider still
        // returns all original packets. Other sources keep running.
        let start = Instant::now();
        for _ in 0..128 {
            encode(&mut coded, odd(), 99, VIDEO);
        }
        let elapsed = start.elapsed();
        let after = video.metrics();
        assert!(after.copies - copies <= 2);
        assert!(after.skipped >= 126);
        assert!(elapsed < Duration::from_secs(1));
        println!(
            "media_loss offered=128 copied={} skipped={} producer_us={}",
            after.copies - copies,
            after.skipped - 1,
            elapsed.as_micros()
        );
        package.revoke("coded_video", "adapter")?;
        wait(&video, |m| !m.ready);
        encode(&mut coded, odd(), 17, VIDEO);
        assert_eq!(video.metrics().copies, after.copies);
        assert_eq!(video.metrics().delivered, 51);
        audio(&mut sound, OPUS);
        wait(&opus, |m| m.delivered == 49);
        package.revoke("raw_video", "observer")?;
        wait(&raw, |m| !m.ready);
        encode(&mut rgb, odd(), 17, VIDEO);
        assert_eq!(raw.metrics().copies, hd.copies);

        // A content mismatch must fail the isolated observation only.
        audio(&mut sound, b"bad");
        wait(&opus, |m| m.failed);
        assert_eq!(opus.metrics().delivered, 49);
        let mut fresh = AudioHooks::default();
        opus.audio(&play(), &ctx, &mut fresh);
        assert!(fresh.is_empty());
        scope.finish();

        // A new activation needs new decisions for both signed components.
        // Slow observations time out even without an explicit revocation.
        package.revoke("coded_video", "observer")?;
        let timeout = attach(package.approve("coded_video")?);
        let mut next = ProviderScope::new(Logger::stderr("media-restart"));
        let mut hooks = EncoderHooks::default();
        timeout.encoder(&play(), &next.context(), &mut hooks);
        wait(&timeout, |m| m.ready);
        encode(&mut hooks, odd(), 99, VIDEO);
        wait(&timeout, |m| m.failed);
        assert_eq!(timeout.metrics().delivered, 0);

        package.revoke("raw_video", "adapter")?;
        let eligible = Arc::new(AtomicBool::new(true));
        let live = source.clone();
        let test = eligible.clone();
        let switched = package.approve("raw_video")?.with_source(
            move |_| Some(live.clone()),
            move || test.load(Ordering::Acquire),
        );
        let mut hooks = EncoderHooks::default();
        switched.encoder(&play(), &next.context(), &mut hooks);
        wait(&switched, |m| m.ready);
        eligible.store(false, Ordering::Release);
        encode(&mut hooks, odd(), 17, VIDEO);
        wait(&switched, |m| !m.ready);
        assert_eq!(switched.metrics().delivered, 0);
        assert_eq!(switched.metrics().stale, 1);
        eligible.store(true, Ordering::Release);
        encode(&mut hooks, odd(), 17, VIDEO);
        assert_eq!(switched.metrics().copies, 1);

        package.revoke("opus", "adapter")?;
        package.revoke("opus", "observer")?;
        let fresh = attach(package.approve("opus")?);
        let mut hooks = AudioHooks::default();
        fresh.audio(&play(), &next.context(), &mut hooks);
        wait(&fresh, |m| m.ready);
        audio(&mut hooks, OPUS);
        wait(&fresh, |m| m.delivered == 1);
        source.store(false, Ordering::Release);
        audio(&mut hooks, OPUS);
        wait(&fresh, |m| !m.ready);
        assert_eq!(fresh.metrics().copies, 1);
        assert_eq!(fresh.metrics().delivered, 1);
        next.finish();
        for observer in [&raw, &sampled, &video, &opus, &timeout, &switched, &fresh] {
            wait(observer, |m| m.retired);
        }
        println!(
            "PASS signed media content, scope, one-use approval, backpressure, timeout, revocation, source loss and independent recovery"
        );
        Ok(())
    })
}
