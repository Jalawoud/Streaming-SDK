//! Size-checked provider_extensions.h tails.
use super::*;

pub const PAD_SNAPSHOT: u32 = 16384;

/// Scalar, padding-free StreamingPadSnapshotV1. Only the application can
/// associate the per-attachment token with a live device handle.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PadSnapshot {
    pub token: u32,
    pub buttons: u32,
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
    pub lt: u8,
    pub rt: u8,
    pub family: u8,
    pub slot: u8,
    pub capabilities: u16,
    pub battery_state: u8,
    pub battery_percent: u8,
    pub motion: u8,
    pub fingers: [u8; 2],
    #[serde(skip)]
    pub reserved: u8,
    pub contact: [[[f32; 3]; 2]; 2],
    pub sensor: [[f32; 3]; 2],
}
const _: () = assert!(size_of::<PadSnapshot>() == 100);

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SnapshotCallbacks {
    pub map: Option<unsafe extern "C" fn(Context, *const PadSnapshot, *mut c_void, u32) -> i32>,
    pub feedback_at: Option<unsafe extern "C" fn(Context, u32, u8, *const LegacyEffect) -> i32>,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct LocalFeedback {
    pub low: u16,
    pub high: u16,
    pub duration_ms: u16,
}
/// Provider-owned audio buffer measurements, exposed as values only.
#[repr(C)]
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AudioMetrics {
    pub sequence: u32,
    pub buffered_us: u32,
    pub target_us: u32,
    pub interval_us: u32,
    pub request_us: u32,
    pub underruns: u32,
    pub refused: u32,
}

impl AudioMetrics {
    pub fn valid(&self) -> bool {
        self.sequence != 0
            && self.request_us != 0
            && [
                self.buffered_us,
                self.target_us,
                self.interval_us,
                self.request_us,
            ]
            .into_iter()
            .all(|n| n <= 10_000_000)
    }
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct Details {
    pub device: u32,
    pub buttons: u32,
    pub capabilities: u16,
    pub fingers: u8,
    pub motion: u8,
    pub contact: [[f32; 3]; 2],
    pub sensor: [[f32; 3]; 2],
}
#[repr(C)]
pub struct DataView {
    pub size: u32,
    pub encoding: *const c_char,
    pub channels: u32,
    pub rate: u32,
    pub speaker_mask: u64,
    pub frame_bytes: usize,
    pub data: *const u8,
    pub bytes: usize,
    pub record_bytes: u64,
    pub offset: u64,
    pub event: u32,
    pub descriptor: *const u8,
    pub descriptor_bytes: usize,
}
#[repr(C)]
pub struct LegacyEffect {
    pub kind: u32,
    pub sequence: u32,
    pub low: u16,
    pub high: u16,
    pub duration_ms: u16,
    pub bytes: u16,
    pub data: [u8; 960],
}

#[repr(C)]
#[derive(Default)]
pub struct Surface {
    pub fingers: u8,
    pub contact: [[f32; 3]; 2],
}
pub type FeedbackFn = unsafe extern "C" fn(Context, u64, *mut LocalFeedback) -> i32;
type Redraw = unsafe extern "C" fn(Context, u64) -> i32;
type Map = unsafe extern "C" fn(Context, *const c_void, *mut c_void, u32) -> i32;
type AudioFn = unsafe extern "C" fn(Context, u64, *mut hooks::Clock) -> i32;
type MetricsFn = unsafe extern "C" fn(Context, *mut AudioMetrics) -> i32;
type DetailsFn = unsafe extern "C" fn(Context, *mut Details) -> i32;
type EffectFn = unsafe extern "C" fn(Context, *const LegacyEffect);
type SubmitFn = unsafe extern "C" fn(Context, *const DataView) -> i32;
type PayloadFn = unsafe extern "C" fn(Context, u32, u32, *const DataView);
#[derive(Default, Clone, Copy)]
#[repr(C)]
pub struct Layer {
    pub viewport: Option<unsafe extern "C" fn(Context, *mut c_void)>,
    pub schedule:
        Option<unsafe extern "C" fn(Context, *const FrameMeta, u32, *mut u32, u32) -> i32>,
    pub extra:
        Option<unsafe extern "C" fn(Context, *mut u8, usize, *const FrameMeta, u64, u32) -> i32>,
    pub submitted: Option<unsafe extern "C" fn(Context, u32, u32)>,
    pub redraw: Option<Redraw>,
}
#[repr(C)]
struct Tail<B, T> {
    base: B,
    tail: T,
}
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct PadTail {
    pub details: Option<DetailsFn>,
    pub feedback: Option<EffectFn>,
    pub surface: Option<unsafe extern "C" fn(Context, u8, *mut Surface) -> i32>,
    pub attached: Option<unsafe extern "C" fn(Context, u8) -> i32>,
    pub battery_at: Option<unsafe extern "C" fn(Context, u8, *mut u8, *mut u8) -> i32>,
    pub attributes: Option<unsafe extern "C" fn(Context, u8, *mut u8, u32) -> i32>,
}
#[derive(Default)]
pub struct Extra {
    pub snapshots: SnapshotCallbacks,
    pub map: Option<Map>,
    pub audio: Option<AudioFn>,
    pub metrics: Option<MetricsFn>,
    pub submit: Option<SubmitFn>,
    pub payload: Option<PayloadFn>,
    pub pad: PadTail,
    pub layer: Layer,
}
impl Extra {
    pub(super) unsafe fn load(p: *const Table, slot: Slot) -> Result<Self> {
        let mut out = Self::default();
        // SAFETY: loader validated the base prefix and trusted package contract.
        let caps = unsafe { (*p).capabilities };
        if caps & PAD_SNAPSHOT != 0 {
            type Source = Tail<Table, SnapshotCallbacks>;
            if slot != Slot::Controllers
                || caps != PAD_SNAPSHOT
                || unsafe { (*p).size } < size_of::<Source>() as u32
                || unsafe { (*p).controllers }.is_some()
            {
                return Err("invalid controller snapshot table".into());
            }
            // SAFETY: The selected slot, capability and table size match.
            out.snapshots = unsafe { (*p.cast::<Source>()).tail };
            if out.snapshots.map.is_none() {
                return Err("missing controller snapshot mapper".into());
            }
            return Ok(out);
        }
        let view = caps & DATA_VIEW != 0;
        const AUDIO_METRICS: u32 = 2048;
        if slot == Slot::Audio && caps & AUDIO_METRICS != 0 && caps & ROLE_V2 == 0 {
            return Err("audio metrics require the V2 table".into());
        }
        match caps & (EXTENDED_ROLE | ROLE_V2) {
            0 if slot == Slot::Data && caps == DATA_VIEW => (),
            0 if !view && slot != Slot::Data => return Ok(out),
            EXTENDED_ROLE if slot == Slot::Desktop && !view => (),
            ROLE_V2 if slot == Slot::Audio || (slot == Slot::VideoFilter && !view) => (),
            ROLE_V2 if slot == Slot::Controllers => (),
            _ => return Err("unsupported media role version".into()),
        }
        macro_rules! tail {
            ($base:ty,$t:ty) => {{
                type Full = Tail<$base, $t>;
                if unsafe { (*p).size } < size_of::<Full>() as u32 {
                    return Err("short extended media table".into());
                }
                unsafe { &(*p.cast::<Full>()).tail }
            }};
        }
        match slot {
            Slot::Data => {
                out.submit = Some(tail!(Table, Option<SubmitFn>).ok_or("missing data callback")?);
            }
            Slot::Desktop => {
                out.map = Some(tail!(Table, Option<Map>).ok_or("missing extended mapper")?)
            }
            Slot::Audio => {
                out.audio = *tail!(Table, Option<AudioFn>);
                if caps & AUDIO_METRICS != 0 {
                    type Output = Tail<Tail<Table, Option<AudioFn>>, Option<SubmitFn>>;
                    out.metrics = Some(
                        tail!(Output, Option<MetricsFn>).ok_or("missing audio metrics callback")?,
                    );
                }
                if view {
                    type Output = Tail<Table, Option<AudioFn>>;
                    out.submit =
                        Some(tail!(Output, Option<SubmitFn>).ok_or("missing audio data callback")?);
                } else if out.audio.is_none() {
                    return Err("missing audio clock".into());
                }
            }
            Slot::VideoFilter => {
                out.layer = *tail!(Table, Layer);
                if out.layer.schedule.is_some() != out.layer.extra.is_some()
                    || (out.layer.redraw.is_some() && out.layer.extra.is_some())
                {
                    return Err("invalid layer schedule callbacks".into());
                }
            }
            Slot::Controllers => {
                out.pad = *tail!(ControllerTable, PadTail);
                if view {
                    type Source = Tail<ControllerTable, PadTail>;
                    out.payload = Some(
                        tail!(Source, Option<PayloadFn>).ok_or("missing device data callback")?,
                    );
                }
                if out.pad.battery_at.is_some() && out.pad.attached.is_none() {
                    return Err("indexed telemetry needs attached indices".into());
                }
            }
            _ => return Err("unsupported provider extension".into()),
        }
        Ok(out)
    }
}
