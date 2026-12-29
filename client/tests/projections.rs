//! Direct linked ViewerHooks outcomes. No device, window, transport or
//! isolation is involved. Worker-facing equivalents have separate tests.
use std::{sync::mpsc, time::Duration};
use streaming_client_sdk::{
    cooperative::{Binding, Lease},
    participation::*,
};

const WAIT: Duration = Duration::from_secs(3);

#[test]
fn audio_observe_sees_pcm_before_audio_filter_and_stops_on_revoke() {
    let mut hooks = ViewerHooks::default();
    let format = PcmFormat {
        channels: 2,
        rate: 48000,
        speaker_mask: 3,
    };
    let (send, recv) = mpsc::channel();
    let owner = Lease::default();
    hooks
        .audio_observe
        .observe(
            Binding::new("meter").only(format).lease(owner.clone()),
            2,
            move |f, samples| send.send((f, samples)).unwrap(),
        )
        .unwrap();
    hooks
        .audio_filter
        .decorate(
            Binding::new("attenuate").only(format).lease(owner.clone()),
            |_, samples| samples.iter_mut().for_each(|v| *v /= 2),
        )
        .unwrap();
    let raw = vec![i16::MIN, i16::MAX, -115, 127];
    let mut pcm = raw.clone();
    hooks.audio(
        PcmFormat {
            speaker_mask: 0,
            ..format
        },
        &mut pcm,
    );
    assert_eq!(pcm, raw);
    hooks.audio(format, &mut vec![5]);
    hooks.audio(format, &mut pcm);
    assert_eq!(pcm, [-16384, 16383, -57, 63]);
    let (recorded, before) = recv.recv_timeout(WAIT).unwrap();
    assert_eq!(recorded, format);
    assert_eq!(&*before, raw);
    owner.revoke();
    assert!(!hooks.audio_observe.active(&format));
    hooks.audio(format, &mut pcm);
    assert_eq!(pcm, [-16384, 16383, -57, 63]);
    assert!(recv.try_recv().is_err());
}

#[test]
fn controller_observe_controller_transform_and_feedback_transform_keep_slots_distinct() {
    let mut hooks = ViewerHooks::default();
    let (send, recv) = mpsc::channel();
    let observe = hooks
        .controller_observe
        .observe(Binding::new("meter").only(1), 2, move |slot, state| {
            send.send((slot, state)).unwrap()
        })
        .unwrap();
    hooks
        .controller_transform
        .decorate(Binding::new("invert").only(1), |_, pad| {
            pad.ly = pad.ly.saturating_neg();
            pad.buttons ^= 0x2000;
        })
        .unwrap();
    let motors = hooks
        .feedback_transform
        .decorate(Binding::new("rumble").only(2), |_, values| values[0] /= 4)
        .unwrap();
    let original = Controller {
        buttons: 0x1400,
        lt: 221,
        rt: 18,
        lx: 4096,
        ly: i16::MIN,
        rx: -789,
        ry: 30001,
    };
    let mut pad = original;
    hooks.controller(0, &mut pad);
    assert_eq!(pad, original);
    hooks.controller(1, &mut pad);
    assert_eq!(recv.recv_timeout(WAIT).unwrap(), (1, original));
    assert_eq!(
        pad,
        Controller {
            buttons: 0x3400,
            ly: i16::MAX,
            ..original
        }
    );
    assert_eq!(hooks.motors(1, [1200, 0]), [1200, 0]);
    assert_eq!(hooks.motors(2, [1200, 0]), [300, 0]);
    observe.revoke();
    motors.revoke();
    assert!(!hooks.controller_observe.active(&1));
    assert_eq!(hooks.motors(2, [1200, 0]), [1200, 0]);
}

#[test]
fn key_transform_input_transform_and_input_shortcut_match_exact_keys() {
    let mut hooks = ViewerHooks::default();
    let invalid = hooks
        .key_transform
        .transform(Binding::new("invalid").only(65).priority(2), |_, _| Some(0))
        .unwrap();
    hooks
        .key_transform
        .transform(Binding::new("remap").only(65), |_, key| Some(*key + 2))
        .unwrap();
    let mapped = |source| {
        let mut key = source;
        hooks.key_transform.apply(&source, &mut key, |_, v| *v != 0);
        key
    };
    assert_eq!((mapped(65), mapped(66)), (67, 66));
    assert_eq!(invalid.failures(), 1);
    hooks
        .input_transform
        .decorate(Binding::new("motion").only(Pointer::Motion), |_, delta| {
            delta[1] = delta[1].saturating_neg()
        })
        .unwrap();
    let mut delta = [-41, 153];
    hooks
        .input_transform
        .apply(&Pointer::Scroll, &mut delta, |_, _| true);
    assert_eq!(delta, [-41, 153]);
    hooks
        .input_transform
        .apply(&Pointer::Motion, &mut delta, |_, _| true);
    assert_eq!(delta, [-41, -153]);
    let trigger = Shortcut {
        scancode: 59,
        modifiers: 3,
    };
    let (tx, rx) = mpsc::channel();
    let key = hooks
        .input_shortcut
        .contribute(Binding::new("hotkey").only(trigger), move |chord, _| {
            tx.send(*chord).unwrap();
            Some(())
        })
        .unwrap();
    let consume = |chord| hooks.input_shortcut.first(&chord, &(), |_| true).is_some();
    assert!(!consume(Shortcut {
        modifiers: 1,
        ..trigger
    }));
    assert!(consume(trigger));
    key.revoke();
    assert!(!consume(trigger));
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), [trigger]);
}

#[test]
fn video_observe_precedes_video_transform_viewport_transform_video_compose_and_frame_proposal() {
    let mut hooks = ViewerHooks::default();
    let info = Picture {
        width: 2,
        height: 2,
        format: 1,
        hdr: false,
        frame: 20,
        rtp: 0xfffe0010,
    };
    let (tx, rx) = mpsc::channel();
    hooks
        .video_observe
        .observe(
            Binding::new("source").only(info),
            1,
            move |metadata, pixels| tx.send((metadata, pixels)).unwrap(),
        )
        .unwrap();
    hooks
        .video_transform
        .decorate(Binding::new("gain").only(info), |_, bytes| {
            bytes.iter_mut().for_each(|v| *v = v.saturating_mul(2))
        })
        .unwrap();
    let view = View {
        source: [0., 0., 1., 1.],
        destination: [0.25, 0., 0.5, 1.],
    };
    hooks
        .viewport_transform
        .contribute(Binding::new("mirror").only(info), move |_, src| {
            let mut copy = src.clone();
            copy.reverse();
            Some((copy, view))
        })
        .unwrap();
    hooks
        .video_compose
        .decorate(Binding::new("stamp").only(info), |_, pixels| {
            pixels[0] = 210
        })
        .unwrap();
    let invalid = hooks
        .frame_proposal
        .contribute(Binding::new("short").only(info).priority(10), |_, _| {
            Some(vec![99])
        })
        .unwrap();
    let valid = hooks
        .frame_proposal
        .contribute(Binding::new("extra").only(info), |_, source| {
            Some(source.iter().map(|v| v / 2).collect())
        })
        .unwrap();
    assert!(hooks.needs_pixels(&info));
    assert!(!hooks.needs_pixels(&Picture { frame: 21, ..info }));
    let mut pixels = vec![15, 27, 32, 80];
    let mut maps = Vec::new();
    hooks.picture(info, &mut pixels, |v| maps.push(v));
    let (meta, before) = rx.recv_timeout(WAIT).unwrap();
    assert_eq!(meta, info);
    assert_eq!(&*before, [15, 27, 32, 80]);
    assert_eq!(maps, [view]);
    assert_eq!(pixels, [210, 64, 54, 30]);
    let select = || {
        hooks
            .frame_proposal
            .first(&info, &pixels, |new| new.len() == pixels.len())
    };
    assert_eq!(select(), Some(vec![105, 32, 27, 15]));
    assert_eq!(invalid.failures(), 1);
    valid.revoke();
    assert_eq!(select(), None);
}

#[test]
fn pacing_observe_preserves_submission_and_feedback_order() {
    let mut hooks = ViewerHooks::default();
    let (tx, rx) = mpsc::channel();
    let lease = hooks
        .pacing_observe
        .observe(Binding::new("graph"), 2, move |(), sample| {
            tx.send(sample).unwrap()
        })
        .unwrap();
    let events = [
        Timing::Submitted {
            id: 55,
            frame: 71,
            rtp: 90030,
            accepted: true,
        },
        Timing::Feedback {
            id: 55,
            kind: 1,
            time_us: 445500,
            observed_us: 445610,
        },
    ];
    for event in events {
        hooks.pacing_observe.publish(&(), &event);
    }
    for expected in events {
        assert_eq!(rx.recv_timeout(WAIT).unwrap(), expected);
    }
    lease.revoke();
    assert!(!hooks.pacing_observe.active(&()));
}

#[test]
fn transport_observe_drops_only_the_slow_subscribers_delivery() {
    let mut hooks = ViewerHooks::default();
    let (entered, slow) = mpsc::channel();
    let (resume, gate) = mpsc::channel();
    let blocked = hooks
        .transport_observe
        .observe(Binding::new("blocked"), 1, move |(), event| {
            entered.send(event).unwrap();
            let _ = gate.recv_timeout(WAIT);
        })
        .unwrap();
    let (publish, fast) = mpsc::channel();
    let other = hooks
        .transport_observe
        .observe(Binding::new("reader"), 3, move |(), event| {
            publish.send(event).unwrap()
        })
        .unwrap();
    let event = Arrival {
        frame: 19,
        rtp: 10230,
        bytes: 951,
        first_us: 123300,
        assembled_us: 123420,
    };
    hooks.transport_observe.publish(&(), &event);
    assert_eq!(slow.recv_timeout(WAIT).unwrap(), event);
    assert_eq!(fast.recv_timeout(WAIT).unwrap(), event);
    for frame in [20, 21] {
        let next = Arrival { frame, ..event };
        hooks.transport_observe.publish(&(), &next);
        assert_eq!(fast.recv_timeout(WAIT).unwrap(), next);
    }
    assert_eq!((blocked.missed(), other.missed()), (1, 0));
    blocked.revoke();
    resume.send(()).unwrap();
    assert_eq!(
        slow.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    assert!(hooks.transport_observe.active(&()));
    other.revoke();
    assert!(!hooks.transport_observe.active(&()));
}
