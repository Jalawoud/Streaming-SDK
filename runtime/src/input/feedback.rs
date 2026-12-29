//! Network callbacks copy into a bounded primary-device mailbox. Only the
//! viewer thread touches the selected provider. Never coalesce a stop away.
use crate::plugins::native::{Controllers, Instance, extra::Effect};
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};
use streaming_client_input::policy;
use streaming_compat::controller::HapticsPcm;

#[derive(Default)]
struct Mailbox {
    device: Option<(u32, u16)>,
    queue: VecDeque<Effect>,
    remote_motors: bool,
    waveform_sequence: Option<u32>,
    reset: bool,
}
impl Mailbox {
    fn enqueue(&mut self, effect: Effect) {
        let kind = effect.kind;
        if kind == 3 {
            if self
                .waveform_sequence
                .is_some_and(|last| effect.sequence.wrapping_sub(last) as i32 <= 0)
            {
                return;
            }
            self.waveform_sequence = Some(effect.sequence);
        }
        if kind == 1 {
            self.remote_motors = effect.low != 0 || effect.high != 0;
        }
        if matches!(kind, 1 | 2 | 6) {
            self.queue
                .retain(|v| v.kind != kind || (kind == 6 && v.low != effect.low));
        }
        // Bursts of 5 ms actuator blocks must never reset the controller
        // or displace a pending stop, LED or trigger update.
        if self.queue.len() == 16
            || (kind == 3 && self.queue.iter().filter(|v| v.kind == 3).count() >= 8)
        {
            if let Some(index) = self.queue.iter().position(|v| v.kind == 3) {
                self.queue.remove(index);
            } else if kind == 3 {
                return;
            } else {
                self.queue.clear();
                self.reset = true;
                self.remote_motors = kind == 1 && (effect.low != 0 || effect.high != 0);
            }
        }
        self.queue.push_back(effect);
    }
}

static BOX: Mutex<Option<Mailbox>> = Mutex::new(None);
pub(super) fn select(device: Option<(u32, u16)>, provider: &mut Instance<Controllers>) {
    let changed = {
        let mut slot = BOX.lock().unwrap();
        if slot.as_ref().is_some_and(|s| s.device == device) {
            false
        } else {
            *slot = Some(Mailbox {
                device,
                queue: VecDeque::with_capacity(16),
                ..Default::default()
            });
            true
        }
    };
    if changed {
        provider.feedback(&Effect::new(0))
    }
    let Some((reset, mut queue)) = BOX.lock().unwrap().as_mut().and_then(|s| {
        (!s.queue.is_empty() || s.reset).then(|| {
            (
                std::mem::take(&mut s.reset),
                std::mem::replace(&mut s.queue, VecDeque::with_capacity(16)),
            )
        })
    }) else {
        return;
    };
    if reset {
        provider.feedback(&Effect::new(0))
    }
    for effect in queue.drain(..) {
        provider.feedback(&effect)
    }
}
pub(super) fn retire(provider: &mut Instance<Controllers>) {
    BOX.lock().unwrap().take();
    provider.feedback(&Effect::new(0))
}

// Map both the linked and package motor paths before mailbox selection.
// A scalar result keeps mutable device state and pointers out of the ABI.
#[unsafe(no_mangle)]
extern "C" fn streaming_input_motors(kind: u32, low: u16, high: u16) -> u32 {
    let motors = policy::motors(kind, low, high, 0);
    let initial = [motors.low, motors.high];
    let values = crate::HOOKS
        .get()
        .map_or(initial, |h| h.motors(kind, initial));
    u32::from(values[0]) | (u32::from(values[1]) << 16)
}

// Returns 1 when the package owns the primary output, including while
// unfocused. No callback can fall through to a retired linked device.
#[unsafe(no_mangle)]
extern "C" fn streaming_pad_effect(
    kind: u32,
    low: u16,
    high: u16,
    seq: u32,
    data: *const u8,
    len: u16,
) -> i32 {
    let mut slot = BOX.lock().unwrap();
    let Some(s) = slot.as_mut() else { return 0 };
    let Some((_, caps)) = s.device else { return 1 };
    let required = match kind {
        1 => 0x2,
        2 => 0x4,
        3 => HapticsPcm::CAPABILITY,
        4 => 0x800,
        7 => 0x2000,
        6 if low == 1 => 0x10,
        6 if low == 2 => 0x20,
        _ => return 1,
    };
    if caps & required == 0 || (len != 0 && data.is_null()) {
        return 1;
    }
    let mut effect = Effect::new(kind);
    effect.low = low;
    effect.high = high;
    effect.sequence = seq;
    if kind == 3 {
        // ControllerHaptics.h wire format 1 is interleaved little-endian S16.
        if len == 0
            || usize::from(len) > usize::from(HapticsPcm::MAX_FRAMES) * HapticsPcm::FRAME_BYTES
            || !usize::from(len).is_multiple_of(HapticsPcm::FRAME_BYTES)
        {
            return 1;
        }
        effect.waveform = Some((
            crate::local_audio::Format {
                channels: 2,
                rate: HapticsPcm::RATE,
                speaker_mask: 0,
            },
            HapticsPcm::FRAME_BYTES,
            c"pcm_s16le",
        ));
    }
    if len > 0 {
        // SAFETY: native callbacks lend exactly len bytes. The mailbox bounds
        // both the count of outstanding copies and each native u16 length.
        effect.data = unsafe { std::slice::from_raw_parts(data, len.into()) }.to_vec();
    }
    s.enqueue(effect);
    1
}

unsafe extern "C" {
    fn ml_pad_local_feedback(low: u16, high: u16, milliseconds: u16);
}
pub(super) fn local_effect(
    received: Instant,
    low: u16,
    high: u16,
    duration: u16,
) -> Option<([u16; 2], u16)> {
    let mapped = policy::motors(5, low, high, duration);
    let initial = [mapped.low, mapped.high];
    let [low, high] = crate::HOOKS.get().map_or(initial, |h| h.motors(5, initial));
    let left = Duration::from_millis(mapped.duration_ms.into())
        .saturating_sub(received.elapsed())
        .as_millis() as u16;
    (left != 0).then_some(([low, high], left))
}

pub(super) fn local(
    provider: Option<&mut Instance<Controllers>>,
    controls: Option<&crate::viewer::controller::Cursor>,
    received: Instant,
    low: u16,
    high: u16,
    duration: u16,
) {
    let Some(([low, high], left)) = local_effect(received, low, high, duration) else {
        return;
    };
    if let Some(p) = provider {
        if !BOX
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|s| s.device.is_some_and(|(_, caps)| caps & 2 != 0) && !s.remote_motors)
        {
            return;
        }
        let mut e = Effect::new(5);
        e.low = low;
        e.high = high;
        e.duration_ms = left;
        p.feedback(&e)
    } else {
        let values = [low, high];
        let [low, high] = controls.map_or(values, |v| v.motors(values));
        // SAFETY: only called from the viewer thread between device polls.
        unsafe { ml_pad_local_feedback(low, high, left) }
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn owner_drains_only_selected_feedback_and_arbitrates_motors() -> crate::control::Result<()> {
    use crate::plugins::{
        native::{Controller, Factory, extension_fixture},
        packaged::Slot,
    };
    let tmp = tempfile::tempdir()?;
    extension_fixture(tmp.path(), Slot::Controllers)?;
    let mut provider = Factory::<Controllers>::fixture(tmp.path())?.controllers()?;
    let mut pads = [Controller::default(); 16];
    assert_eq!(provider.controllers(&mut pads)?, 3);
    assert!(provider.attached(1)? && provider.attached(2)? && !provider.attached(3)?);
    assert_eq!(provider.battery_at(1)?, Some((2, 77)));
    assert_eq!(provider.battery_at(2)?, None);
    assert_eq!(provider.surface()?.unwrap().contact[1][0], 0.75);
    assert_eq!(pads[0].family, 4);
    let details = provider.details()?.unwrap();
    assert_eq!(details.contact[0][1], 0.25);
    assert_eq!(details.sensor[0][0], -0.5);
    unsafe extern "C" {
        fn ml_pad_attribute_size(family: u8, caps: u16) -> i32;
    }
    let size = unsafe { ml_pad_attribute_size(pads[0].family as u8, details.capabilities) };
    assert!(size > 0);
    assert_eq!(unsafe { ml_pad_attribute_size(1, 2) }, 0);
    assert_eq!(
        unsafe { ml_pad_attribute_size(1, details.capabilities) },
        -1
    );
    let mut attr = vec![0; size as usize];
    provider.attributes(0, &mut attr)?;
    assert_eq!(attr.last(), Some(&13));
    assert!(provider.attributes(0, &mut attr[1..]).is_err());
    select(Some((details.device, details.capabilities)), &mut provider);
    let data = [3; 4096];
    let send = |kind, low, n| streaming_pad_effect(kind, low, 0, 0, data.as_ptr(), n);
    assert_eq!(send(1, 7, 0), 1);
    send(3, 0, 960);
    send(4, 0, 1);
    send(4, 0, 4096);
    local(Some(&mut provider), None, Instant::now(), 1, 1, 250);
    select(Some((details.device, details.capabilities)), &mut provider);
    send(1, 0, 0);
    select(Some((details.device, details.capabilities)), &mut provider);
    local(Some(&mut provider), None, Instant::now(), 1, 1, 250);
    send(3, 0, 960);
    select(None, &mut provider);
    send(1, 7, 0);
    select(Some((999, 0)), &mut provider);
    retire(&mut provider);
    assert_eq!(send(1, 7, 0), 0);
    drop(provider);
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("events"))?,
        "open\nreset\nmotors\nwave\ndevice\nwide\nlocal\nreset\nreset\nreset\nclose\n"
    );
    Ok(())
}

#[test]
fn haptics_overflow_preserves_control_feedback_and_ignores_stale_blocks() {
    let mut mailbox = Mailbox::default();
    mailbox.enqueue(Effect::new(1)); // Pending motor stop.
    for sequence in 0..32 {
        mailbox.enqueue(Effect {
            sequence,
            ..Effect::new(3)
        });
    }
    mailbox.enqueue(Effect {
        sequence: 3,
        ..Effect::new(3)
    });
    assert_eq!(mailbox.queue[0].kind, 1);
    assert!(mailbox.queue.iter().skip(1).map(|v| v.sequence).eq(24..32));
    for _ in 0..15 {
        mailbox.enqueue(Effect::new(4));
    }
    mailbox.enqueue(Effect {
        sequence: 32,
        ..Effect::new(3)
    });
    assert!(!mailbox.reset);
    assert_eq!(mailbox.queue.len(), 16);
    assert_eq!(mailbox.queue[0].kind, 1);
    assert!(mailbox.queue.iter().skip(1).all(|v| v.kind == 4));
}
