//! Real session-hook binaries drive the same packet processor as the
//! GameStream decoder. Use an in-memory check after the device-side unpack.
use super::*;
use crate::{
    local_audio::{Format, unpack_pcm},
    plugins::{authority, sdk_worker::Builtin},
};
use serde_json::{Value, json};
use std::{path::Path, time::Instant};

const FORMAT: Format = Format {
    channels: 2,
    rate: 48000,
    speaker_mask: 3,
};
const QUIET: &str = "core.session-hooks.quiet";
const CENTER: &str = "core.session-hooks.center";
const SNAPSHOT: &[u8] = br#"{"op":"snapshot"}"#;
const SILENCE: &[u8] = br#"{"op":"mix","gain":0,"balance":0,"mono":false,"ceiling":32768}"#;

fn snapshot(hook: &mut Hook) -> Result<Value> {
    let data = hook.scope.request(&hook.stop, 88, SNAPSHOT)?.unwrap();
    Ok(serde_json::from_slice(&data)?)
}

fn packet(samples: &[i16]) -> Vec<u8> {
    let mut bytes = (samples.len() as i32 / 2).to_le_bytes().to_vec();
    bytes.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
    bytes
}

fn check(viewer: &Viewer, src: &[u8], expected: &[i16]) -> Result<()> {
    let mut scratch = Vec::new();
    let out = viewer.pcm(FORMAT, src, &mut scratch);
    assert_eq!(&src[..4], &out[..4]);
    let mut pcm = Vec::new();
    assert_eq!(
        unpack_pcm(out, 5760, 2, &mut pcm)?,
        expected.len() as i32 / 2
    );
    assert_eq!(pcm, expected);
    Ok(())
}

fn decoded(viewer: &Viewer, sandbox: bool, disk: bool) -> Result<()> {
    let open = || Builtin::new("core.opus-sdl");
    let mut decoder = if sandbox {
        authority::test_in_worker(open)?
    } else {
        open()?
    };
    let format = [b'F', 0x80, 0xbb, 0, 0, 240, 0, 240, 0, 1, 1, 0, 1];
    assert_eq!(decoder.request(&format, 1)?, [1]);
    let mut encoder = crate::audio_fixture::ToneEncoder::new()?;
    let mut signal = 0u64;
    let mut packets = Vec::new();
    for index in 0..16 {
        let pcm = std::array::from_fn(|i| {
            let phase = index * 240 + i / 2;
            (if i % 2 == 0 {
                (phase % 80) as i16 - 40
            } else {
                20 - (phase % 60) as i16
            }) * 700
        });
        let mut buf = [0; 1275];
        let n = encoder.encode(&pcm, &mut buf)?;
        let mut request = vec![b'P'];
        if index != 9 {
            request.extend_from_slice(&buf[..n]);
        }
        let original = decoder.request(&request, 964)?;
        let mut expected = Vec::with_capacity(480);
        for [a, b, c, d] in original[4..].as_chunks::<4>().0 {
            let attenuate = |x: i16| i32::from((x / 2).clamp(-12000, 12000));
            let l = attenuate(i16::from_le_bytes([*a, *b]));
            let r = attenuate(i16::from_le_bytes([*c, *d]));
            let output = ((l + r) / 2) as i16;
            expected.extend([output, output]);
            signal += u64::from(output.unsigned_abs());
        }
        assert_eq!(expected.len(), 480);
        check(viewer, &original, &expected)?;
        if disk && index < 10 {
            packets.push(viewer.pcm(FORMAT, &original, &mut Vec::new()).to_vec());
        }
    }
    assert!(signal > 1_000_000);
    if disk {
        crate::local_audio::test_pcm_queue(&packets)?;
        let samples = fs::read("mixed.raw")?;
        let mut offset = 0;
        for packet in packets {
            let block = &packet[4..];
            offset += samples[offset..]
                .windows(block.len())
                .position(|bytes| bytes == block)
                .unwrap_or_else(|| {
                    panic!(
                        "missing 240-frame block after byte {offset} in {}-byte SDL disk output",
                        samples.len()
                    )
                });
            offset += block.len();
        }
        eprintln!(
            "isolated={sandbox}: mapped SDL disk playback matched 2400 stereo frames including one concealed packet"
        );
    }
    eprintln!(
        "isolated={sandbox} Opus plus one loss packet: 3840 frames exactly attenuated, limited and folded to mono before device unpack, absolute signal {signal}"
    );
    Ok(())
}

fn timing(viewer: &Viewer, label: &str) {
    if std::env::var_os("STREAMING_VIEWER_BENCH").is_none() {
        return;
    }
    let data = packet(&[25000; 480]);
    let mut scratch = Vec::new();
    let mut times = Vec::with_capacity(4000);
    for _ in 0..4000 {
        let now = Instant::now();
        std::hint::black_box(viewer.pcm(FORMAT, &data, &mut scratch));
        times.push(now.elapsed().as_nanos());
    }
    times.sort_unstable();
    eprintln!(
        "audio plan {label} n=4000 stereo 240 frames scratch={} bytes p50={}ns p95={}ns p99={}ns",
        scratch.len(),
        times[2000],
        times[3800],
        times[3960]
    );
}

fn run(root: &Path, sandbox: bool, disk: bool) -> Result<()> {
    use streaming_sandbox::Supervision;
    let (_temp, manager) = packages(root, [("quiet", true), ("center", true)])?;
    let viewer = Arc::new(Viewer::default());
    let original = [30000, -8000, i16::MIN, i16::MAX, -45, 17];
    let data = packet(&original);
    let soft = [12000, -4000, -12000, 12000, -22, 8];
    let centered = [11000, 11000, 0, 0, -14, -14];
    let both = [4000, 4000, 0, 0, -7, -7];
    let mut scratch = Vec::new();
    assert!(std::ptr::eq(
        viewer.pcm(FORMAT, &data, &mut scratch),
        data.as_slice()
    ));
    timing(&viewer, "idle");
    let mut denied = Hook::open(&manager, &viewer, QUIET, sandbox)?;
    assert!(denied.scope.request(&denied.stop, 90, SILENCE).is_err());
    if sandbox {
        assert!(denied.poll(1000, "snapshot") > 0);
        assert!(!denied.scope.waiting());
        denied.scope.answer("revoke");
    } else {
        denied.step(1000, "snapshot", false);
    }
    assert!(denied.scope.request(&denied.stop, 90, SILENCE).is_err());
    assert!(snapshot(&mut denied).is_err());
    assert!(
        denied
            .scope
            .request(
                &denied.stop,
                91,
                br#"{"op":"equalizer","bass":100,"mid":100,"treble":100,"crossfeed":0}"#
            )
            .is_err()
    );
    check(&viewer, &data, &original)?;
    drop(denied);
    let mut quiet = Hook::open(&manager, &viewer, QUIET, sandbox)?;
    quiet.step(1000, "snapshot", true);
    assert!(snapshot(&mut quiet)?.get("samples").is_none());
    check(&viewer, &data, &original)?;
    quiet.step(51000, "snapshot", true);
    quiet.step(101000, "mix", true);
    check(&viewer, &data, &soft)?;
    timing(&viewer, "one filter and observer");
    let mut center = Hook::open(&manager, &viewer, CENTER, sandbox)?;
    if sandbox {
        assert!(!Arc::ptr_eq(
            &surface::channel(&quiet),
            &surface::channel(&center)
        ));
    }
    center.step(1000, "snapshot", true);
    assert_eq!(quiet.ticket, u64::from(!sandbox));
    assert_eq!(center.ticket, u64::from(!sandbox));
    assert!(
        center
            .scope
            .request(
                &center.stop,
                92,
                br#"{"op":"equalizer","bass":100,"mid":100,"treble":100,"crossfeed":0}"#
            )
            .unwrap()
            .is_some()
    );
    center.step(51000, "mix", true);
    check(&viewer, &data, &both)?;
    assert!(snapshot(&mut center)?.get("samples").is_none());
    let one = snapshot(&mut quiet)?;
    assert_eq!(one["samples"]["pcm"], json!(original));
    assert_eq!(one["samples"]["channels"], 2);
    assert_eq!(one["samples"]["speaker_mask"], 3);
    assert_eq!(one["samples"]["rate"], 48000);
    assert_eq!(one["levels"]["channels"], 2);
    assert_eq!(one["levels"]["peak"].as_array().unwrap().len(), 2);
    assert!(snapshot(&mut quiet)?.get("samples").is_none());
    let large = (0..600).map(|i| i - 300).collect::<Vec<i16>>();
    viewer.pcm(FORMAT, &packet(&large), &mut scratch);
    assert_eq!(
        snapshot(&mut quiet)?["samples"]["pcm"],
        json!(&large[..512])
    );
    timing(&viewer, "two filters and observer");
    decoded(&viewer, sandbox, disk)?;
    // A second playback has neither the PCM grant nor either instruction.
    check(&Viewer::default(), &data, &original)?;
    // Losing the observer process must not cancel the mono contributor.
    if sandbox {
        let worker = surface::channel(&quiet);
        let lock = worker.process.lock().unwrap();
        check(&viewer, &data, &both)?;
        drop(lock);
        eprintln!("busy worker mutex did not block sample delivery or local mixing");
        drop(worker.process.lock().unwrap().take());
        assert!(!worker.activation.active());
    } else {
        quiet.stop.stop();
    }
    assert!(snapshot(&mut quiet).is_err());
    check(&viewer, &data, &centered)?;
    center.step(101000, "trim", true);
    check(&viewer, &data, &centered)?;
    let surround = Format {
        channels: 6,
        speaker_mask: 63,
        ..FORMAT
    };
    let mut surround_packet = packet(&original);
    surround_packet[..4].copy_from_slice(&1i32.to_le_bytes());
    let mut expected = packet(&[15000, -4000, i16::MIN, 13106, -27, 10]);
    expected[..4].copy_from_slice(&1i32.to_le_bytes());
    assert_eq!(
        viewer.pcm(surround, &surround_packet, &mut scratch),
        expected
    );
    let other = Format {
        speaker_mask: 0x60f,
        ..surround
    };
    assert_eq!(
        viewer.pcm(other, &surround_packet, &mut scratch),
        surround_packet
    );
    center.scope.answer("revoke");
    assert!(
        center
            .scope
            .request(
                &center.stop,
                93,
                br#"{"op":"equalizer","bass":100,"mid":100,"treble":100,"crossfeed":0}"#
            )
            .is_err()
    );
    assert_eq!(
        viewer.pcm(surround, &surround_packet, &mut scratch),
        surround_packet
    );
    eprintln!("isolated={sandbox}: verified independent 5.1 trim, alternate layout and revocation");
    check(&viewer, &data, &original)?;
    assert!(center.scope.request(&center.stop, 90, SILENCE).is_err());
    eprintln!(
        "isolated={sandbox}: sample access and mix separately approved. Latest 256 frames, no pre-consent data, either peer absent, separate session, retirement and launcher revocation checked"
    );
    Ok(())
}

#[test]
#[ignore = "requires SDK User isolation and a C11 compiler, run alone"]
fn isolated_viewer_audio() -> Result<()> {
    let root = tempfile::tempdir()?;
    build_examples(root.path())?;
    for name in ["quiet", "center"] {
        let binary = root.path().join(name).join("core-plugins").join(format!(
            "core.session-hooks.{name}.{}",
            std::env::consts::DLL_EXTENSION
        ));
        eprintln!(
            "{name} SHA256 {}",
            hex::encode(openssl::sha::sha256(&fs::read(binary)?))
        );
    }
    for sandbox in [false, true] {
        run(root.path(), sandbox, false)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires SDK User isolation, SDL disk driver and C11 compiler"]
fn isolated_pcm_device() -> Result<()> {
    const PROBE: &str = "STREAMING_TEST_PCM_DISK";
    if let Ok(mode) = std::env::var(PROBE) {
        assert!(matches!(&*mode, "native" | "worker"));
        assert_eq!(std::env::var("SDL_AUDIODRIVER")?, "disk");
        assert_eq!(std::env::var("SDL_AUDIO_DRIVER")?, "disk");
        assert_eq!(std::env::var("SDL_DISKAUDIOFILE")?, "mixed.raw");
        assert_eq!(std::env::var("SDL_AUDIO_DISK_OUTPUT_FILE")?, "mixed.raw");
        let cwd = std::env::current_dir()?;
        let private = tempfile::tempdir_in(&cwd)?;
        let plugins = private.path().join("core-plugins");
        fs::create_dir(&plugins)?;
        let _app =
            crate::Application::new("Test audio", "test.audio").initialize_with_paths(Paths {
                private_data: Some(private.path().to_owned()),
                bundled_plugins: Some(plugins),
            })?;
        let sdl = sdl2::init()?;
        let audio = sdl.audio()?;
        assert_eq!(audio.current_audio_driver(), "disk");
        return run(cwd.parent().unwrap(), mode == "worker", true);
    }
    let root = tempfile::tempdir()?;
    build_examples(root.path())?;
    for mode in ["native", "worker"] {
        let dir = root.path().join(mode);
        fs::create_dir(&dir)?;
        let result = std::process::Command::new(std::env::current_exe()?)
            .current_dir(dir)
            .args([
                "isolated_pcm_device",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(PROBE, mode)
            .env("SDL_AUDIODRIVER", "disk")
            .env("SDL_AUDIO_DRIVER", "disk")
            .env("SDL_DISKAUDIOFILE", "mixed.raw")
            .env("SDL_AUDIO_DISK_OUTPUT_FILE", "mixed.raw")
            .output()?;
        let log = String::from_utf8_lossy(&result.stderr);
        eprint!("{log}");
        assert!(
            result.status.success() && log.contains("matched 2400 stereo frames"),
            "disk test failed for {mode}: {}",
            String::from_utf8_lossy(&result.stdout)
        );
    }
    Ok(())
}
