//! Local input transforms, RTSP response construction and calibration bytes.
use super::{Value, json};
use streaming_host_sdk::{
    rtsp::{Header, MAX_BODY_BYTES, RtspResponse, is_token},
    stream::{GamepadEffect, InputEvent, KeyboardText},
};

fn input() -> Value {
    let word = "夜".repeat(10) + "42";
    let key = KeyboardText::new(&word).unwrap();
    assert_eq!(key.as_str(), word);
    assert!(KeyboardText::new("").is_none());
    assert!(KeyboardText::new(&(word + "!")).is_none());
    assert!(InputEvent::Text(key).controller_slot().is_none());
    let mut state = InputEvent::GamepadState {
        pad: 3,
        active_mask: 8,
        buttons: 555,
        left_trigger: 8,
        right_trigger: 22,
        left_x: -100,
        left_y: i16::MIN,
        right_x: 101,
        right_y: -101,
    };
    let slot = state.controller_slot().unwrap();
    state.adjust_sticks(100, true, false);
    let InputEvent::GamepadState {
        left_x,
        left_y,
        right_x,
        right_y,
        buttons,
        ..
    } = state
    else {
        panic!("wrong event type")
    };
    assert_eq!((right_x, right_y, buttons), (101, -101, 555));
    let mut effect = GamepadEffect::Rumble { low: 300, high: 50 };
    effect.attenuate(50, 100);
    let GamepadEffect::Rumble { low, high } = effect else {
        panic!("wrong effect type")
    };
    json!([key.as_str().len(), slot, left_x, left_y, low, high])
}

fn response() -> Value {
    assert!(is_token("X-Sample"));
    assert!(!is_token("X Sample"));
    assert!(Header::new("X-Sample", "1\r\n").is_err());
    assert!(RtspResponse::ok().with_header("CSeq", "42").is_err());
    assert!(
        RtspResponse::ok()
            .with_body(vec![0; MAX_BODY_BYTES + 1])
            .is_err()
    );
    let body = vec![77; MAX_BODY_BYTES];
    let reply = RtspResponse::ok()
        .with_header("X-Sample", "42")
        .unwrap()
        .with_body(&body[..])
        .unwrap();
    assert_eq!(reply.headers(), &[Header::new("X-Sample", "42").unwrap()]);
    assert_eq!(reply.body(), body);
    json!([reply.headers().len(), reply.body().len()])
}

#[cfg(target_os = "linux")]
fn calibration() -> Value {
    use streaming_host_sdk::{
        frame_processor::Format,
        stream::dmabuf::{GammaLut, GammaLutSource},
    };
    let format = Format {
        width: 8192,
        height: 1,
    };
    format.validate().unwrap();
    assert!(
        Format {
            width: 8193,
            ..format
        }
        .validate()
        .is_err()
    );
    let source = GammaLutSource {
        drm_card: 0,
        crtc_id: 11,
        blob_id: 7,
    };
    let rows = vec![[0, 0, 65535], [65535, 65535, 0]];
    assert!(GammaLut::new(source, vec![rows[0]]).is_none());
    let bytes = GammaLut::new(source, rows.clone()).unwrap().to_le_bytes();
    let lut = GammaLut::from_le_bytes(&bytes).unwrap();
    assert!(GammaLut::from_le_bytes(&bytes[1..]).is_none());
    assert_eq!(lut.source(), source);
    assert_eq!(lut.entries(), rows);
    json!(lut.sample([32768, 65535, 0]))
}

pub(super) fn sample() -> Value {
    #[cfg(target_os = "linux")]
    let gamma = calibration();
    #[cfg(not(target_os = "linux"))]
    let gamma = Value::Null;
    json!([input(), response(), gamma])
}
