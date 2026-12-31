//! This separate opt-in test uses only a synthetic sink on a private server.
//! Never fall back to the desktop mix or select an actual sound device.
use super::*;
use std::{
    env,
    io::Write,
    process::{Command, Stdio},
};
use streaming_host_audio::{CheckedAudioStream, LinuxDesktopAudioProvider};
use streaming_host_sdk::outcome::Decision;

#[test]
#[ignore = "requires the private Pulse test server, signed sample_worker and libopus"]
fn signed_filter_survives_opus_and_retires_during_capture() {
    let sink = env::var("STREAMING_TEST_PRIVATE_PULSE_SINK").expect("private sink required");
    assert!(sink.starts_with("streaming_sdk_private_pcm_"));
    let server = env::var("PULSE_SERVER").expect("explicit private Pulse socket required");
    assert_eq!(
        server,
        format!("unix:{}/pulse/native", env::var("XDG_RUNTIME_DIR").unwrap())
    );
    let sinks = Command::new("pactl")
        .args(["-s", &server, "list", "short", "sinks"])
        .output()
        .unwrap();
    assert!(sinks.status.success());
    let names = String::from_utf8(sinks.stdout).unwrap();
    let names: Vec<_> = names
        .lines()
        .map(|s| s.split_whitespace().nth(1).unwrap())
        .collect();
    assert!(names.contains(&sink.as_str()));
    assert!(
        names.iter().all(|&s| s == "auto_null" || s == sink),
        "expected a private test server"
    );

    for (app, ms) in [(42, 5), (46, 10)] {
        let f = fixture(&["pcm_filter"]);
        let (bindings, _watch) = begin(&f, CERT, true, app, None);
        let log = Logger::stderr("private-pcm");
        let provider = LinuxDesktopAudioProvider {
            duration_ms: ms,
            sink: Some(sink.clone()),
        };
        let mut decision = Decision::default();
        let effect = bindings.audio_processing(&log).unwrap();
        let audio = provider
            .open_with_processing(&mut decision, Some(effect))
            .unwrap();
        decision.check_result(true).unwrap();
        let mut stream = CheckedAudioStream::new(audio, log);
        let mut player = Command::new("pacat")
            .args([
                "--playback",
                "--raw",
                "--format=s16le",
                "--rate=48000",
                "--channels=2",
                "--latency-msec=10",
                &format!("--device={sink}"),
            ])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = player.stdin.take().unwrap();
        let writer = std::thread::spawn(move || {
            for _ in 0..16 {
                let mut data = Vec::with_capacity(4800 * 4);
                for n in 0..4800 {
                    for hz in [600., 1200.] {
                        let sample = (12000.
                            * (std::f64::consts::TAU * hz * n as f64 / 48000.).sin())
                            as i16;
                        data.extend_from_slice(&sample.to_le_bytes());
                    }
                }
                input.write_all(&data).unwrap();
            }
            drop(input);
            assert!(player.wait().unwrap().success());
        });
        let count = 600 / ms;
        let mut opus = Vec::new();
        let mut last = None;
        let end = Instant::now() + Duration::from_secs(4);
        for index in 0..(count * 2) {
            let packet = loop {
                assert!(Instant::now() < end, "capture did not complete");
                if let Some(packet) = stream.next_packet(Duration::from_millis(50)).unwrap() {
                    break packet;
                }
            };
            if let Some(seq) = last.replace(packet.sequence) {
                assert_eq!(packet.sequence, seq + 1);
            }
            opus.extend_from_slice(&(packet.data.len() as u32).to_le_bytes());
            opus.extend_from_slice(&packet.data);
            if index + 1 == count {
                f.revoke();
            }
        }
        drop(stream);
        writer.join().unwrap();
        wait(|| stopped(&f));
        // Verify only the synthetic packets in memory with an independent decoder.
        let mut oracle = Command::new("python3")
            .args([
                "-I",
                "-c",
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/tests/opus_filter_oracle.py"
                )),
                &(ms * 48).to_string(),
                &count.to_string(),
            ])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        oracle.stdin.take().unwrap().write_all(&opus).unwrap();
        assert!(oracle.wait().unwrap().success());
    }
}
