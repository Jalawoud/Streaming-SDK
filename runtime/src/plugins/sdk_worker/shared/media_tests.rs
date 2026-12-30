//! Run real embedded policies with independently specified fixture outputs.
//! No display, input device, audio playback or live transport is needed.
use super::super::{Builtin, Execution, desktop, grayscale};
use super::*;

struct Pair {
    native: Builtin,
    worker: Channel,
}

impl Pair {
    fn new(owner: &'static str) -> Result<Self> {
        let native = Builtin::new(owner)?;
        assert!(matches!(native.mode, Execution::Native(_)));
        let worker = Channel::open(owner)?;
        assert_eq!(worker.lane, lane(owner));
        Ok(Self { native, worker })
    }

    fn check(&mut self, input: &[u8], expected: &[u8]) -> Result<()> {
        assert_eq!(self.native.request(input, expected.len())?, expected);
        assert_eq!(self.worker.call(input, expected.len())?, expected);
        Ok(())
    }
}

fn preferences() -> Result<()> {
    let mut hud = Pair::new("core.hud")?;
    let expected = serde_json::json!({
        "contract":"stats-layout/1", "scale_percent":100,
        "rows":["stream_stats","compact_vrr","capture_latency_estimate"]
    });
    let input = b"stats-layout/1\n";
    for bytes in [
        hud.native.request(input, 512)?,
        hud.worker.call(input, 512)?,
    ] {
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes)?,
            expected
        );
    }
    let mut policy = Pair::new("core.input-policy")?;
    let fields: Vec<u8> = [6000u16, 3500, 750]
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
    policy.check(b"input-policy/1\n", &fields)?;
    assert!(hud.worker.call(b"input-policy/1\n", 512).is_err());
    assert!(hud.worker.call(input, 512).is_err());
    policy.check(b"input-policy/1\n", &fields)?;
    eprintln!(
        "stock HUD layout, input dead zone, speed, hold time and unrelated role refusal passed"
    );
    Ok(())
}

fn mappings() -> Result<()> {
    let mut pointer = Pair::new("core.sdl-desktop")?;
    for swap in 0..=1 {
        for reverse in 0..=1 {
            for trackpad in 0..=1 {
                let input = [1, swap, reverse, trackpad];
                let map = pointer.worker.call(&input, desktop::BYTES)?;
                assert_eq!(map, pointer.native.request(&input, desktop::BYTES)?);
                assert_eq!([map[4], map[41], map[231], map[232]], [65, 27, 92, 0]);
                let buttons = if swap == 1 {
                    [3, 2, 1, 4, 5]
                } else {
                    [1, 2, 3, 4, 5]
                };
                assert_eq!(map[256..261], buttons);
                for (v, actual) in (-127i8..=127).zip(&map[261..516]) {
                    assert_eq!(*actual as i8, if reverse == 1 { -v } else { v });
                }
                // Absolute touch moves and presses on contact. Trackpad
                // motion is relative and a tap generates both button edges.
                let touch = if trackpad == 1 {
                    [0, 2, 0, 12]
                } else {
                    [5, 1, 8, 8]
                };
                assert_eq!(map[516..], touch);
            }
        }
    }
    let mut pad = Pair::new("core.sdl-gamepad")?;
    let mut map = vec![
        3, 0, 0, 0, 10, 12, 13, 14, 15, 5, 4, 6, 7, 8, 9, 0, 1, 2, 3, 20,
    ];
    // Find the first source value that rounds to each output step.
    let mut previous = 0;
    for raw in 0..=32767u32 {
        let level = (255 * raw + 16383) / 32767;
        if level != previous {
            map.extend_from_slice(&(raw as u16).to_le_bytes());
            previous = level;
        }
    }
    assert_eq!(map.len(), 530);
    pad.check(b"sdl-gamepad/1\x00\x01\x02\x03\x03", &map)?;
    #[cfg(windows)]
    {
        let mut xinput = Pair::new("core.xinput")?;
        for mask in 1u8..16 {
            let mut request = b"xinput/1".to_vec();
            request.push(mask);
            xinput.check(&request, &[mask.trailing_zeros() as u8])?;
        }
        eprintln!("stock XInput all 15 slot bitmaps passed");
    }
    eprintln!(
        "stock desktop 8 preference tuples, 255 wheel values, all four touch flags and SDL pad mapping with 255 trigger thresholds passed"
    );
    Ok(())
}

fn color() -> Result<()> {
    let mut grayscale = Pair::new("core.grayscale")?;
    for percent in [0u32, 37, 100] {
        let mut expected = Vec::with_capacity(grayscale::TABLE_BYTES);
        for bits in [8, 10] {
            let levels = 1 << bits;
            for original in 0..levels {
                let sample = (original * (100 - percent) + percent * (levels / 2) + 50) / 100;
                let bytes = (sample as u16).to_le_bytes();
                expected.extend_from_slice(&bytes[..if bits == 8 { 1 } else { 2 }]);
            }
        }
        grayscale.check(&[percent as u8], &expected)?;
    }
    assert!(
        grayscale
            .worker
            .call(&[101], grayscale::TABLE_BYTES)
            .is_err()
    );
    eprintln!(
        "stock grayscale full 8-bit and 10-bit tables at 0, 37 and 100 percent and over-range refusal passed"
    );
    Ok(())
}

fn audio() -> Result<()> {
    let format = [b'F', 0x80, 0xbb, 0, 0, 240, 0, 240, 0, 1, 1, 0, 1];
    let mut encoder = crate::audio_fixture::ToneEncoder::new()?;
    let mut encoded = Vec::new();
    for index in 0..16 {
        let mut packet = [0; 1275];
        let pcm = std::array::from_fn(|i| {
            let t = (index * 240 + i / 2) as i32;
            (if i % 2 == 0 { t % 64 - 32 } else { 20 - t % 40 }) as i16 * 320
        });
        let size = encoder.encode(&pcm, &mut packet)?;
        let mut data = vec![b'P'];
        data.extend_from_slice(&packet[..size]);
        encoded.push(data);
    }
    for owner in [
        "core.opus-sdl",
        // Only Linux publishes this second stock role for selection.
        #[cfg(target_os = "linux")]
        "core.stereo-worker",
    ] {
        let mut sink = Pair::new(owner)?;
        sink.check(&format, &[1])?;
        let mut energy = 0i64;
        let mut error = 0i64;
        for packet in &encoded {
            let reference = sink.native.request(packet, 964)?;
            let actual = sink.worker.call(packet, 964)?;
            for output in [&actual, &reference] {
                assert_eq!(output.len(), 964);
                assert_eq!(output[..4], 240i32.to_le_bytes());
            }
            for (a, b) in actual[4..]
                .as_chunks::<2>()
                .0
                .iter()
                .zip(reference[4..].as_chunks::<2>().0)
            {
                let x = i64::from(i16::from_le_bytes(*a));
                let y = i64::from(i16::from_le_bytes(*b));
                energy += y * y;
                error += (x - y) * (x - y);
            }
        }
        // Native libopus and the embedded implementation can round
        // differently. Check real signal energy and 40 dB agreement.
        assert!(
            energy > 1_000_000_000 && error <= energy / 10_000,
            "{owner}: intact Opus signal={energy}, squared error={error}"
        );
        // Loss concealment is synthesized independently by each libopus
        // version. Check duration, non-silence and recovery on both paths
        // without comparing a prediction to a different codec's prediction.
        sink.check(&format, &[1])?;
        for (index, packet) in encoded.iter().enumerate() {
            let input = if index == 8 {
                &b"P"[..]
            } else {
                packet.as_slice()
            };
            for output in [
                sink.native.request(input, 964)?,
                sink.worker.call(input, 964)?,
            ] {
                assert_eq!(output.len(), 964);
                assert_eq!(output[..4], 240i32.to_le_bytes());
                assert!(
                    output[4..].iter().any(|&byte| byte != 0),
                    "{owner}: silent packet {index}"
                );
            }
        }
        let mut invalid = format;
        invalid[12] = 2;
        sink.check(&invalid, &[0])?;
        assert!(sink.worker.call(b"P", 964).is_err());
        eprintln!(
            "{owner}: 16 intact stereo packets and 16 with one loss, 7680 frames, signal={energy} squared error={error}, invalid map retired"
        );
    }
    Ok(())
}

#[test]
#[ignore = "requires real SDK User isolation, run alone"]
fn isolated_stock_media() -> Result<()> {
    preferences()?;
    mappings()?;
    color()?;
    audio()?;
    Ok(())
}

#[test]
#[ignore = "requires real SDK User isolation, run alone"]
fn isolated_stock_policies() -> Result<()> {
    use super::super::transport::{Capabilities, Media};
    use serde_json::json;
    let mut seat = Pair::new("core.multiseat")?;
    let feature = |id, capability| {
        json!({
            "provider":"multiuser","id":id,"client":"core.multiseat",
            "version":1,"capability":capability
        })
    };
    let console = feature("multiseat", "console");
    let isolated = feature("multiseat", "isolated");
    let managed = feature("multiseat-managed", "session-worker");
    let prepare = |hosted, selector| {
        json!({"Prepare": {
            "context":{"hosted":hosted}, "selector":selector, "current":47989,
            "port":48189, "automatic":true
        }})
    };
    for (request, expected) in [
        (
            json!({"Library":[[console,managed],"OtherPort",{"hosted":false}]}),
            json!({"Ok":"Managed"}),
        ),
        (
            json!({"Lookup":{"Connected":[isolated]}}),
            json!({"Ok":"Ready"}),
        ),
        (
            json!({"Lookup":{"Connected":[console]}}),
            json!({"Ok":"Incompatible"}),
        ),
        (json!({"Lookup":"Unpaired"}), json!({"Ok":"Unpaired"})),
        (
            json!({"Verify":[[console,managed],"Managed"]}),
            json!({"Ok":null}),
        ),
        (
            json!({"Verify":[[console],"Isolated"]}),
            json!({"Err":"WrongDesktop"}),
        ),
        (
            prepare(true, "isolated"),
            json!({"Ok":{"Managed":{"retry":true}}}),
        ),
        (prepare(true, "console"), json!({"Err":"Hosted"})),
        (prepare(false, "isolated:48189"), json!({"Ok":"Legacy"})),
        (prepare(false, "isolated:48190"), json!({"Err":"Changed"})),
    ] {
        seat.check(
            &serde_json::to_vec(&request)?,
            &serde_json::to_vec(&expected)?,
        )?;
    }
    eprintln!(
        "stock Multiseat native and isolated Library, Lookup, Verify and Prepare matched 10 expected decisions including wrong desktop, hosted denial and changed port"
    );

    let mut common = Pair::new("core.common-c")?;
    let mut caps = Capabilities {
        sunshine: true,
        pyro: false,
        extensions: [false; 7],
        audio: false,
        mapped: false,
    };
    common.check(&caps.encode(), &[0, 0])?;
    caps.audio = true;
    for index in 0..7 {
        caps.extensions[index] = true;
        common.check(&caps.encode(), &[1, 1])?;
        caps.extensions[index] = false;
    }
    caps.pyro = true;
    caps.mapped = true;
    common.check(&caps.encode(), &[1, 2])?;
    assert!(caps.plan(&[0, 2]).is_none());
    assert!(caps.plan(&[1, 1]).is_none());
    for (profile, format) in [(1, 0), (0x200, 1), (0x8000, 2), (0x10000, 3)] {
        let media = Media {
            profile,
            channels: 2,
            hdr: false,
            full_range: false,
            bitrate: 8000,
            encrypted_video: false,
            encrypted_audio: false,
        };
        // SDR, 1024-byte packets, 6400 kbps and exactly two channels.
        let reply = [format, 2, 0x87, 0, 4, 0, 25, 0, 0, 1, 1, 0, 1];
        let offer = media.encode();
        common.check(&offer, &reply)?;
        assert!(media.parameters(&offer, &reply).is_some());
    }
    let media = Media {
        profile: 0x40000,
        channels: 6,
        hdr: true,
        full_range: true,
        bitrate: 200_000,
        encrypted_video: true,
        encrypted_audio: true,
    };
    let mut offer = media.encode();
    offer.extend([4, 2, 0, 1, 2, 3, 4, 6]); // channel 6 is out of bounds
    offer.extend([4, 2, 0, 1, 2, 3, 4, 5]);
    // HDR, 992-byte packets, capped at 100000 kbps with the valid mapping.
    let mut reply = [
        3, 5, 0xa7, 0xe0, 3, 0xa0, 0x86, 1, 0, 4, 2, 0, 1, 2, 3, 4, 5,
    ];
    common.check(&offer, &reply)?;
    assert!(media.parameters(&offer, &reply).is_some());
    reply.swap(11, 12);
    assert!(media.parameters(&offer, &reply).is_none());
    eprintln!(
        "stock common-c native and isolated matched 9 plans and 5 numeric offers across four codec families and encrypted six-channel mapping, downgrade and unoffered mapping rejected locally"
    );
    Ok(())
}

#[test]
#[ignore = "requires real SDK User isolation, run alone"]
fn isolated_stock_close() -> Result<()> {
    let mut prior = Channel::open("core.input-policy")?;
    let mut sibling = Channel::open("core.input-policy")?;
    let input = b"input-policy/1\n";
    let expected = prior.call(input, 6)?;
    let core = Arc::clone(&prior.core);
    let id = prior.id;
    let lane = prior.lane;
    drop(prior);
    let mut frame = vec![0; HEADER];
    frame.extend_from_slice(input);
    let failure = core.exchange(id, lane, CALL, 6, frame, None).unwrap_err();
    assert_eq!(failure.to_string(), "core role refused request");
    assert_eq!(sibling.call(input, 6)?, expected);
    let mut fresh = Channel::open("core.input-policy")?;
    assert_ne!(id, fresh.id);
    assert_eq!(fresh.call(input, 6)?, expected);
    eprintln!("stock OPEN, CALL, CLOSE, stale channel denied, sibling and fresh role passed");
    Ok(())
}

#[cfg(any(target_os = "linux", all(windows, target_env = "gnu")))]
#[test]
#[ignore = "requires real SDK User isolation and C compiler, run alone"]
fn isolated_stock_repair() -> Result<()> {
    use super::super::{authority, isolation};
    use std::ffi::{CString, c_void};
    type Call = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_void, usize) -> i32;
    type Replay = unsafe extern "C" fn(*mut c_void, Call, *mut u32) -> i32;
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let ext = if cfg!(windows) { "dll" } else { "so" };
    let driver = root.join(format!("stock-repair-consumer.{ext}"));
    let mut build = crate::fixture_compiler()?;
    build
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "-std=c11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-shared",
            "-I../client/include",
        ])
        .arg(if cfg!(windows) {
            "-static-libgcc"
        } else {
            "-fPIC"
        })
        .args(["native/tests/stock_repair.c", "-lm", "-o"])
        .arg(&driver);
    assert!(build.status()?.success());
    let harness = CString::new(driver.as_os_str().as_encoded_bytes())?;
    // As in the real stock presenter the path selects the embedded policy
    // by role label. No external GPU implementation or graphics device.
    let role = root.join(format!("core.video-repair.fsr3.{ext}"));
    #[cfg(target_os = "linux")]
    let role = CString::new(role.as_os_str().as_encoded_bytes())?;
    #[cfg(windows)]
    let role = {
        use std::os::windows::ffi::OsStrExt;
        role.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let mut counts = [0u32; 9];
    authority::test_in_worker(|| -> Result<()> {
        let _scope = authority::playback(false, false)?;
        assert!(authority::isolated());
        // SAFETY: the harness is compiled from stock_repair.c. All buffers
        // remain borrowed for one synchronous operation and the active
        // playback scope authorizes the fixed FSR role.
        let rc = unsafe {
            let library = sdl2::sys::SDL_LoadObject(harness.as_ptr());
            assert!(!library.is_null(), "{}", sdl2::get_error());
            let symbol = sdl2::sys::SDL_LoadFunction(library, c"exercise_stock_repair".as_ptr());
            assert!(!symbol.is_null(), "{}", sdl2::get_error());
            let run = std::mem::transmute::<*mut c_void, Replay>(symbol);
            let channel = isolation::streaming_sdk_start(
                c"core.video-repair.fsr3".as_ptr(),
                role.as_ptr().cast(),
            );
            assert!(!channel.is_null(), "embedded repair role not available");
            let rc = run(channel, isolation::streaming_sdk_call, counts.as_mut_ptr());
            isolation::streaming_sdk_stop(channel);
            sdl2::sys::SDL_UnloadObject(library);
            rc
        };
        assert_eq!(rc, 0, "stock_repair.c line {rc}, counts {counts:?}");
        Ok(())
    })?;
    let [
        targets,
        copies,
        candidates,
        repairs,
        gaps,
        stalls,
        earliest,
        observations,
        changes,
    ] = counts;
    eprintln!(
        "stock repair matched native on 288 frames, {targets} targets, {copies} retained, {candidates} candidates, {repairs} repairs, {gaps} long gaps, {stalls} stall plans, {earliest} earliest times, {observations} observe-only frames, {changes} size-dependent changes, repeated handshake denied"
    );
    Ok(())
}
