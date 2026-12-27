use crate::{ffi::*, validate};
use std::ffi::c_char;
use std::fmt;

macro_rules! codes {
    ($(#[$outer:meta])* $name:ident: $ty:ident { $($(#[$inner:meta])* $label:ident = $value:tt),+ $(,)? }) => {
        $(#[$outer])*
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr($ty)]
        pub enum $name {
            $($(#[$inner])* $label = $value),+
        }

        impl TryFrom<$ty> for $name {
            type Error = Error;

            fn try_from(code: $ty) -> Result<Self, Error> {
                match code {
                    $($value => Ok(Self::$label),)+
                    _ => Err(Error::contract(concat!("Unrecognized ", stringify!($name)))),
                }
            }
        }
    };
}

codes!(Status: i32 {
    Invalid = VS_INVALID,
    Incompatible = VS_INCOMPATIBLE,
    Unavailable = VS_UNAVAILABLE,
    Unsupported = VS_UNSUPPORTED,
    Failed = VS_FAILED,
    Contract = VS_CONTRACT,
    Busy = VS_BUSY,
    Limit = VS_LIMIT,
    Denied = VS_DENIED,
});

codes!(#[derive(Default)] Codec: u32 { #[default] H264 = VS_H264, Hevc = VS_HEVC, Av1 = VS_AV1, PyroWave = VS_PYROWAVE });
codes!(#[derive(Default)] BitDepth: u32 { #[default] Eight = 8, Ten = 10 });
codes!(#[derive(Default)] Chroma: u32 { #[default] Yuv420 = 420, Yuv444 = 444 });
codes!(PixelFormat: u32 {
    Rgba8 = VS_RGBA8,
    Bgra8 = VS_BGRA8,
    Rgb10a2 = VS_RGB10A2,
    Bgr10a2 = VS_BGR10A2,
    Rgba16Float = VS_RGBA16_FLOAT,
    Nv12 = VS_NV12,
    P010 = VS_P010,
    I420 = VS_I420,
    I444 = VS_I444,
    I420P10 = VS_I420P10,
    I444P10 = VS_I444P10,
});
codes!(Phase: u32 {
    Preparing = VS_PREPARING,
    Activated = VS_ACTIVATED,
    Connected = VS_CONNECTED,
    Paused = VS_PAUSED,
    Aborted = VS_ABORTED,
    Ended = VS_ENDED,
    AppStarting = VS_APP_STARTING,
    AppRunning = VS_APP_RUNNING,
    AppLaunchFailed = VS_APP_LAUNCH_FAILED,
    AppStatusUnavailable = VS_APP_STATUS_UNAVAILABLE,
    AppExited = VS_APP_EXITED,
    AppUnsuccessfulExit = VS_APP_UNSUCCESSFUL_EXIT,
    AppRetiring = VS_APP_RETIRING,
});

/// Process-local session and PLAY generation, with requested stream properties.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Stream {
    pub session_id: u64,
    pub generation: u64,
    pub resuming: bool,
    pub app_id: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_bps: u64,
    pub codec: Codec,
    pub bit_depth: BitDepth,
    pub chroma: Chroma,
    pub hdr_requested: bool,
    pub audio: bool,
    pub audio_duration_ms: u32,
    pub controller: bool,
    pub haptics_pcm: bool,
}

impl From<&Stream> for vs_stream {
    fn from(s: &Stream) -> Self {
        let mut flags = 0;
        for (set, flag) in [
            (s.resuming, VS_RESUMING),
            (s.hdr_requested, VS_HDR_REQUESTED),
            (s.audio, VS_AUDIO),
            (s.controller, VS_CONTROLLER),
            (s.haptics_pcm, VS_HAPTICS_PCM),
        ] {
            if set {
                flags |= flag;
            }
        }
        Self {
            session_id: s.session_id,
            generation: s.generation,
            app_id: s.app_id,
            width: s.width,
            height: s.height,
            fps: s.fps,
            bitrate_bps: s.bitrate_bps,
            codec: s.codec as u32,
            bit_depth: s.bit_depth as u32,
            chroma: s.chroma as u32,
            audio_duration_ms: s.audio_duration_ms,
            flags,
        }
    }
}

impl TryFrom<&vs_stream> for Stream {
    type Error = Error;

    fn try_from(s: &vs_stream) -> Result<Self, Error> {
        if !validate::stream(s) {
            return Err(Error::invalid("Invalid requested stream properties"));
        }
        Ok(Self {
            session_id: s.session_id,
            generation: s.generation,
            app_id: s.app_id,
            width: s.width,
            height: s.height,
            fps: s.fps,
            bitrate_bps: s.bitrate_bps,
            codec: s.codec.try_into()?,
            bit_depth: s.bit_depth.try_into()?,
            chroma: s.chroma.try_into()?,
            audio_duration_ms: s.audio_duration_ms,
            resuming: s.flags & VS_RESUMING != 0,
            hdr_requested: s.flags & VS_HDR_REQUESTED != 0,
            audio: s.flags & VS_AUDIO != 0,
            controller: s.flags & VS_CONTROLLER != 0,
            haptics_pcm: s.flags & VS_HAPTICS_PCM != 0,
        })
    }
}

/// Only present values are proposed. Explicit zero and false remain distinct
/// from preserving the host's current preference.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Plan {
    pub prefer_encoder: Option<String>,
    pub rumble_percent: Option<u8>,
    pub haptics_percent: Option<u8>,
    pub stick_deadzone: Option<u16>,
    pub invert_left_y: Option<bool>,
    pub invert_right_y: Option<bool>,
}

fn put(dst: &mut [c_char], src: &str) -> Result<(), Error> {
    if src.len() >= dst.len() || src.as_bytes().contains(&0) {
        return Err(Error::contract("A field exceeded the ABI string limits"));
    }
    for (d, b) in dst.iter_mut().zip(src.bytes()) {
        *d = b as c_char;
    }
    dst[src.len()] = 0;
    Ok(())
}

fn get(src: &[c_char]) -> Result<String, Error> {
    validate::text(src)
        .map(str::to_owned)
        .ok_or_else(|| Error::contract("Missing string terminator or invalid UTF-8 text"))
}

impl TryFrom<Plan> for vs_plan {
    type Error = Error;

    fn try_from(p: Plan) -> Result<Self, Error> {
        let mut raw = Self::default();
        if let Some(identifier) = p.prefer_encoder {
            raw.fields |= VS_PREFER_ENCODER;
            put(&mut raw.prefer_encoder, &identifier)?;
        }
        for (flag, dst, opt) in [
            (
                VS_RUMBLE_PERCENT,
                &mut raw.rumble_percent,
                p.rumble_percent.map(u32::from),
            ),
            (
                VS_HAPTICS_PERCENT,
                &mut raw.haptics_percent,
                p.haptics_percent.map(u32::from),
            ),
            (
                VS_STICK_DEADZONE,
                &mut raw.stick_deadzone,
                p.stick_deadzone.map(u32::from),
            ),
            (
                VS_INVERT_LEFT_Y,
                &mut raw.invert_left_y,
                p.invert_left_y.map(u32::from),
            ),
            (
                VS_INVERT_RIGHT_Y,
                &mut raw.invert_right_y,
                p.invert_right_y.map(u32::from),
            ),
        ] {
            if let Some(value) = opt {
                raw.fields |= flag;
                *dst = value;
            }
        }
        if !validate::plan(&raw) {
            return Err(Error::contract(
                "The plugin returned an invalid session plan",
            ));
        }
        Ok(raw)
    }
}

impl TryFrom<vs_plan> for Plan {
    type Error = Error;

    fn try_from(p: vs_plan) -> Result<Self, Error> {
        if !validate::plan(&p) {
            return Err(Error::contract(
                "The plugin returned an invalid session plan",
            ));
        }
        let has = |flag| p.fields & flag != 0;
        Ok(Self {
            prefer_encoder: has(VS_PREFER_ENCODER)
                .then(|| get(&p.prefer_encoder))
                .transpose()?,
            rumble_percent: has(VS_RUMBLE_PERCENT).then_some(p.rumble_percent as u8),
            haptics_percent: has(VS_HAPTICS_PERCENT).then_some(p.haptics_percent as u8),
            stick_deadzone: has(VS_STICK_DEADZONE).then_some(p.stick_deadzone as u16),
            invert_left_y: has(VS_INVERT_LEFT_Y).then_some(p.invert_left_y != 0),
            invert_right_y: has(VS_INVERT_RIGHT_Y).then_some(p.invert_right_y != 0),
        })
    }
}

/// Log-safe, single-line cause and effect, each at most 255 UTF-8 bytes.
/// Preserve an existing audit ID across delegation or a fallback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    pub reason: String,
    pub effect: String,
    pub audit_id: Option<u64>,
}

impl Diagnostic {
    pub fn new(reason: impl Into<String>, effect: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            effect: effect.into(),
            audit_id: None,
        }
    }

    pub fn with_audit_id(mut self, id: u64) -> Self {
        self.audit_id = Some(id);
        self
    }

    fn encode(&self, action: u32) -> Result<vs_outcome, Error> {
        let mut raw = vs_outcome {
            action,
            has_audit_id: self.audit_id.is_some().into(),
            audit_id: self.audit_id.unwrap_or_default(),
            ..Default::default()
        };
        put(&mut raw.reason, &self.reason)?;
        put(&mut raw.effect, &self.effect)?;
        let status = if action == VS_FAILURE {
            VS_FAILED
        } else {
            VS_OK
        };
        if !validate::outcome(status, &raw) {
            return Err(Error::contract(
                "A changed outcome lacked a valid explanation",
            ));
        }
        Ok(raw)
    }

    pub(super) fn decode(raw: &vs_outcome) -> Result<Self, Error> {
        Ok(Self {
            reason: get(&raw.reason)?,
            effect: get(&raw.effect)?,
            audit_id: (raw.has_audit_id != 0).then_some(raw.audit_id),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Error {
    pub status: Status,
    pub diagnostic: Diagnostic,
}

impl Error {
    pub fn new(status: Status, reason: impl Into<String>, effect: impl Into<String>) -> Self {
        Self {
            status,
            diagnostic: Diagnostic::new(reason, effect),
        }
    }

    pub fn with_audit_id(mut self, id: u64) -> Self {
        self.diagnostic.audit_id = Some(id);
        self
    }

    pub(super) fn invalid(reason: &str) -> Self {
        Self::new(Status::Invalid, reason, "The operation was not dispatched")
    }

    pub(super) fn contract(reason: &str) -> Self {
        Self::new(
            Status::Contract,
            reason,
            "The caller cannot rely on this reply",
        )
    }

    pub(super) fn reply_violation(reason: &str, raw: &vs_outcome) -> Self {
        let mut error = Self::contract(reason);
        error.diagnostic.audit_id = (raw.has_audit_id == 1).then_some(raw.audit_id);
        error
    }

    pub(super) fn encode(&self, out: &mut vs_outcome) -> vs_status {
        match self.diagnostic.encode(VS_FAILURE) {
            Ok(raw) => {
                *out = raw;
                self.status as vs_status
            }
            Err(_) => {
                // Avoid recursive error reporting for malformed explanations.
                *out = vs_outcome {
                    action: VS_FAILURE,
                    has_audit_id: self.diagnostic.audit_id.is_some().into(),
                    audit_id: self.diagnostic.audit_id.unwrap_or_default(),
                    ..Default::default()
                };
                let _ = put(&mut out.reason, "Invalid failure explanation");
                let _ = put(&mut out.effect, "The caller cannot rely on this reply");
                VS_CONTRACT
            }
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Do not expose library paths, arbitrary plugin text or request details.
        write!(f, "Portable plugin operation failed ({:?})", self.status)
    }
}

impl std::error::Error for Error {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Fulfilled,
    Fallback(Diagnostic),
    Degraded(Diagnostic),
}

impl Outcome {
    pub(super) fn encode(&self) -> Result<vs_outcome, Error> {
        match self {
            Self::Fulfilled => Ok(vs_outcome {
                action: VS_FULFILLED,
                ..Default::default()
            }),
            Self::Fallback(d) | Self::Degraded(d) => {
                let action = if matches!(self, Self::Fallback(_)) {
                    VS_FALLBACK
                } else {
                    VS_DEGRADED
                };
                d.encode(action).map_err(|mut e| {
                    e.diagnostic.audit_id = d.audit_id;
                    e
                })
            }
        }
    }

    pub(super) fn decode(status: vs_status, raw: &vs_outcome) -> Result<Self, Error> {
        if !validate::outcome(status, raw) {
            return Err(Error::reply_violation(
                "The callee returned an invalid operation outcome",
                raw,
            ));
        }
        match raw.action {
            VS_FULFILLED => Ok(Self::Fulfilled),
            VS_FALLBACK => Ok(Self::Fallback(Diagnostic::decode(raw)?)),
            VS_DEGRADED => Ok(Self::Degraded(Diagnostic::decode(raw)?)),
            VS_FAILURE => Err(Error {
                status: status.try_into()?,
                diagnostic: Diagnostic::decode(raw)?,
            }),
            _ => Err(Error::contract("The callee omitted its decision")),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
#[must_use = "deliver changed outcomes to the host logger"]
pub struct Completion<T> {
    pub value: T,
    pub outcome: Outcome,
}

impl<T> Completion<T> {
    pub fn fulfilled(value: T) -> Self {
        Self {
            value,
            outcome: Outcome::Fulfilled,
        }
    }
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Completion<U> {
        Completion {
            value: f(self.value),
            outcome: self.outcome,
        }
    }
}

pub type Reply<T> = Result<Completion<T>, Error>;
