//! Local planning checks. Each screen, process and audio sample is synthetic.
use super::super::{bytes, call, peer};
use super::{Endpoint, Result, Value, json, parse};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use streaming_host_sdk::{
    encoder::{BitDepth, Chroma, Codec},
    session::{
        ColorMatrix, StreamInfo, StreamPlan, Workload,
        processing::{AudioPlan, GamepadPlan, InputPlan, LaunchPlan},
        screens::{MAX_SCREENS, ScreenUsage, Slot, select_slot},
    },
};

fn plans() -> Value {
    let mut stream = StreamInfo {
        session_id: 1,
        generation: 33,
        app_id: 42,
        resuming: false,
        width: 640,
        height: 480,
        fps: 60,
        bitrate_bps: 9_000_000,
        codec: Codec::H264,
        bit_depth: BitDepth::Eight,
        chroma: Chroma::Yuv420,
        hdr_requested: false,
        audio: true,
        audio_duration_ms: 5,
        controller: true,
        haptics_pcm: true,
    };
    let plan = LaunchPlan::for_stream(&stream, true, false).unwrap();
    assert!(
        LaunchPlan::new(42, 33, true, false)
            .unwrap()
            .matches(&stream)
    );
    assert!(LaunchPlan::new(42, 0, true, false).is_none());
    assert!(plan.matches(&stream) && plan.keep_visible() && !plan.disable_renderer_vsync());
    stream.generation += 1;
    assert!(!plan.matches(&stream));
    let pad = GamepadPlan::new(0b101, 311, 61, 47).unwrap();
    assert!(pad.applies_to(0) && pad.applies_to(2));
    assert!(!pad.applies_to(1) && !pad.applies_to(16));
    let audio = AudioPlan::new(70, 81).unwrap();
    let input = InputPlan::new(155).unwrap();
    assert!(AudioPlan::new(255, 81).is_none());
    assert!(InputPlan::new(201).is_none());
    let mut preferences = StreamPlan {
        prefer_encoder: Some("allowed".into()),
        ..Default::default()
    };
    let mut invalid = 0;
    preferences.merge(
        StreamPlan {
            prefer_encoder: Some("bad id".into()),
            haptics_percent: Some(47),
            ..Default::default()
        },
        |_| invalid += 1,
    );
    assert_eq!(invalid, 1);
    assert_eq!(preferences.prefer_encoder.as_deref(), Some("allowed"));
    assert_eq!(preferences.haptics_percent, Some(pad.haptics_percent()));
    json!([
        plan.app_id(),
        plan.generation(),
        pad.slots(),
        pad.stick_deadzone(),
        pad.rumble_percent(),
        pad.haptics_percent(),
        audio.percentages(),
        input.pointer_percent()
    ])
}

fn matrix() -> [u16; 3] {
    let rows = [[0, 0, 1000, 0], [0, 1000, 0, 0], [500, 0, 0, 0]];
    let matrix = ColorMatrix::new(rows).unwrap();
    assert_eq!(*matrix.rows(), rows);
    assert!(ColorMatrix::new([[1000, 1, 0, 0]; 3]).is_none());
    let conversion = [[1., 0., 0., 0.], [0., 1., 0., 0.], [0., 0., 1., 0.]];
    assert_eq!(
        matrix.compose(conversion),
        [[0., 0., 1., 0.], [0., 1., 0., 0.], [0.5, 0., 0., 0.]]
    );
    let mut map = BTreeMap::new();
    matrix.write_tuning(&mut map);
    assert_eq!(ColorMatrix::from_tuning(&map), Some(matrix));
    ColorMatrix::clear_tuning(&mut map);
    assert!(ColorMatrix::from_tuning(&map).is_none());
    matrix.apply_rgb([32, 64, 128], 255)
}

fn screens(endpoint: &mut Endpoint) -> Result<Value> {
    use Slot::*;
    let mut slots = [Empty; MAX_SCREENS as usize];
    assert_eq!(select_slot(&slots, true), Some(0));
    slots[1] = Starting;
    assert_eq!(select_slot(&slots, true), None);
    slots[3] = Streaming.shared(Stopping);
    slots[4] = Retained.shared(Empty);
    assert_eq!(select_slot(&slots, false), Some(4));
    let mut usage = ScreenUsage::default();
    assert_eq!(usage.lifecycle(), "released");
    for slot in slots {
        usage.observe(slot);
    }
    assert_eq!(usage.lifecycle(), "ready");
    let request = json!([
        false,
        [
            ["empty"],
            ["starting"],
            ["stopping"],
            ["streaming", "stopping"],
            ["retained", "empty"]
        ]
    ]);
    let result = call(endpoint, "screens", request)?;
    assert!(call(endpoint, "screens", json!([true, [["unknown"]]])).is_err());
    Ok(result)
}

pub(super) fn sample() -> Result<Value> {
    let generation = Arc::new(AtomicU64::new(7));
    let active = generation.clone();
    let moved = generation.clone();
    let workload = Workload::new(
        move || Some(active.load(Ordering::Relaxed)),
        move |pid, stamp| {
            if pid == 52 {
                moved.store(8, Ordering::Relaxed);
            }
            stamp == 33
        },
    );
    assert_eq!(workload.generation(), Some(7));
    assert!(workload.owns(7, 51, 33));
    assert!(!workload.owns(7, 51, 34) && !workload.owns(7, 52, 33));
    assert!(!workload.owns(7, 51, 33) && workload.owns(8, 51, 33));
    let mut endpoint = Endpoint::open_with("session", b"{}", move |name, data| match name {
        "session.workload.generation" => Ok(bytes(json!(generation.load(Ordering::Relaxed)))),
        "session.workload.member" => {
            let (pid, stamp): (u32, u64) = serde_json::from_slice(data).unwrap();
            if pid == 52 {
                generation.store(9, Ordering::Relaxed);
            }
            Ok(bytes(json!(stamp == 33)))
        }
        _ => peer(name, data),
    })?;
    for (input, result) in [
        ([8, 51, 33], true),
        ([8, 51, 34], false),
        ([8, 52, 33], false),
        ([8, 51, 33], false),
        ([9, 51, 33], true),
    ] {
        assert_eq!(
            call(&mut endpoint, "workload.owns", json!(input))?,
            json!(result)
        );
    }
    let current = parse(&endpoint.call("workload.generation", b"")?);
    Ok(json!([plans(), matrix(), screens(&mut endpoint)?, current]))
}

/// Compare private in-memory transformations in the same trusted and
/// isolated worker binary. No device or live stream is opened here.
pub(super) fn transforms() -> Value {
    use streaming_host_sdk::stream::{GAMEPAD_HAPTICS_BYTES, GamepadEffect, InputEvent};
    let base = AudioPlan::new(80, 100)
        .unwrap()
        .with_compression(4000, 60)
        .unwrap();
    let cap = AudioPlan::new(100, 75)
        .unwrap()
        .with_compression(6000, 25)
        .unwrap();
    let mut samples = [[15000, -16000], [-2500, 4000]];
    base.intersect(cap).apply(&mut samples);
    assert_eq!(samples, [[6000, -6000], [-2000, 3000]]);
    assert!(base.with_compression(32768, 0).is_none());
    let axes = InputPlan::axes(50, 125).unwrap().percentages();
    assert!(InputPlan::axes(100, 201).is_none());
    let plan = GamepadPlan::channels(1, [300, 17000], [100, 25], [100, 10]).unwrap();
    assert!(GamepadPlan::channels(1, [0, 0], [100, 101], [100, 10]).is_none());
    let mut event = InputEvent::GamepadState {
        pad: 0,
        active_mask: 1,
        buttons: 7,
        left_trigger: 90,
        right_trigger: 30,
        left_x: 301,
        left_y: -300,
        right_x: 17000,
        right_y: -17001,
    };
    event.adjust_stick_pair(plan.deadzones(), false, false);
    let InputEvent::GamepadState {
        pad: 0,
        active_mask: 1,
        buttons: 7,
        left_trigger: 90,
        right_trigger: 30,
        left_x,
        left_y,
        right_x,
        right_y,
    } = event
    else {
        panic!("altered controller identity or controls")
    };
    let mut rumble = GamepadEffect::Rumble {
        low: 1000,
        high: 2000,
    };
    let mut block = Box::new([0; GAMEPAD_HAPTICS_BYTES]);
    for frame in block.chunks_exact_mut(4) {
        frame[..2].copy_from_slice(&5000i16.to_le_bytes());
        frame[2..].copy_from_slice(&(-5000i16).to_le_bytes());
    }
    let mut feedback = GamepadEffect::HapticsPcm(block);
    for effect in [&mut rumble, &mut feedback] {
        effect.attenuate_channels(plan.motors(), plan.haptics());
    }
    let GamepadEffect::Rumble { low, high } = rumble else {
        unreachable!()
    };
    let GamepadEffect::HapticsPcm(block) = feedback else {
        unreachable!()
    };
    let stereo = block
        .chunks_exact(4)
        .map(|frame| {
            [
                i16::from_le_bytes([frame[0], frame[1]]),
                i16::from_le_bytes([frame[2], frame[3]]),
            ]
        })
        .inspect(|pair| assert_eq!(*pair, [5000, -500]))
        .count();
    json!({"axes": axes, "haptic_frames": stereo, "motors":[low,high], "pcm":samples,
           "sticks":[left_x,left_y,right_x,right_y]})
}
