use super::*;
use std::ffi::{CStr, CString, c_char};
use streaming_client_sdk::timing_feed::{StatsLayout, StreamStats};
use streaming_client_hud::{Format, Presentation};

pub(super) struct Hud {
    presentation: Option<Presentation>,
    disabled: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    width: u32,
    height: u32,
    fps: u32,
    codec: String,
    #[serde(default)]
    stats: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    combine_drops: bool,
    #[serde(default)]
    rows: Vec<String>,
    #[serde(default)]
    policy: String,
    #[serde(default)]
    latency: String,
}

// Corresponds to StreamingHudContentV1. Every field is an inline byte array.
#[repr(C)]
#[derive(Clone)]
struct Content {
    count: u32,
    text: [[u8; 256]; 16],
    policy: [u8; 448],
    latency: [u8; 128],
}

unsafe extern "C" {
    fn streaming_players_hud(
        format: Option<Format>,
        stats: *const StreamStats,
        stats_size: usize,
        width: u32,
        height: u32,
        fps: u32,
        codec: *const c_char,
        combine_drops: i32,
        content: *mut Content,
        content_size: usize,
    ) -> i32;
}

fn field<const N: usize>(s: &str) -> Result<[u8; N]> {
    if s.len() >= N || s.contains('\0') {
        return Err(Error::invalid("invalid HUD text length or embedded NUL"));
    }
    let mut bytes = [0; N];
    bytes[..s.len()].copy_from_slice(s.as_bytes());
    Ok(bytes)
}

fn text(bytes: &[u8]) -> Result<&str> {
    CStr::from_bytes_until_nul(bytes)
        .ok()
        .and_then(|s| s.to_str().ok())
        .ok_or_else(|| Error::failed("invalid HUD text encoding"))
}

impl Content {
    fn new(s: &Sample) -> Result<Self> {
        if s.rows.len() > 16 {
            return Err(Error::invalid("too many HUD rows"));
        }
        let mut out = Self {
            count: s.rows.len() as u32,
            text: [[0; 256]; 16],
            policy: field(&s.policy)?,
            latency: field(&s.latency)?,
        };
        for (dst, row) in out.text.iter_mut().zip(&s.rows) {
            if row.is_empty() || row.contains(['\r', '\n']) {
                return Err(Error::invalid("expected a nonempty, single-line HUD row"));
            }
            *dst = field(row)?;
        }
        Ok(out)
    }

    fn reply(&self, source: &str) -> Result<Vec<u8>> {
        let rows = self
            .text
            .get(..self.count as usize)
            .ok_or_else(|| Error::failed("invalid HUD row count"))?
            .iter()
            .map(|b| text(b))
            .collect::<Result<Vec<_>>>()?;
        json(object!({"source":source, "rows":rows,
            "policy":text(&self.policy)?, "latency":text(&self.latency)?}))
    }
}

impl Hud {
    fn format(&mut self, input: &[u8]) -> Result<Vec<u8>> {
        let s: Sample = parse(input)?;
        if !(1..=i32::MAX as u32).contains(&s.width)
            || !(1..=i32::MAX as u32).contains(&s.height)
            || s.fps == 0
            || s.codec.is_empty()
            || s.codec.len() > 128
            || s.codec.chars().any(char::is_control)
        {
            return Err(Error::invalid("invalid HUD video description"));
        }
        let codec = CString::new(s.codec.as_str()).map_err(Error::invalid)?;
        let original = Content::new(&s)?;
        // Fill omitted counters from the SDK's repr(C) snapshot. gpu_draw_us
        // belongs to the renderer and is intentionally skipped in timing JSON.
        let mut values = serde_json::to_value(StreamStats::default())?;
        let mut gpu_draw_us = 0;
        for (key, value) in s.stats {
            if key == "gpu_draw_us" {
                gpu_draw_us = serde_json::from_value(value)?;
            } else {
                *values
                    .get_mut(key)
                    .ok_or_else(|| Error::invalid("unknown stream counter"))? = value;
            }
        }
        let mut stats: StreamStats = serde_json::from_value(values)?;
        stats.gpu_draw_us = gpu_draw_us;
        let render = |format: Option<Format>| {
            let mut out = original.clone();
            // SAFETY: the C bridge checks both structure sizes. All strings
            // are terminated and the library stays loaded through formatting.
            let status = unsafe {
                streaming_players_hud(
                    format,
                    &stats,
                    size_of::<StreamStats>(),
                    s.width,
                    s.height,
                    s.fps,
                    codec.as_ptr(),
                    s.combine_drops.into(),
                    &mut out,
                    size_of::<Content>(),
                )
            };
            if status < 0 {
                return Err(Error::failed("HUD ABI size mismatch"));
            }
            Ok((status, out))
        };
        if let Some(provider) = self.presentation.as_ref().filter(|_| !self.disabled) {
            let (status, out) = render(Some(provider.formatter()))?;
            if status == 1
                && let Ok(reply) = out.reply("selected")
            {
                return Ok(reply);
            }
            // Reject even a partial edit. Retain the validated layout and
            // library, and stop invoking this formatter for the session.
            self.disabled = true;
        }
        let (_, out) = render(None)?;
        out.reply(if self.disabled {
            "formatter_rejected"
        } else {
            "bundled"
        })
    }
}

pub(super) fn call(
    slot: &mut Option<Hud>,
    peer: Option<&Peer>,
    method: &str,
    input: &[u8],
) -> Result<Vec<u8>> {
    match method {
        "hud.open" => {
            if slot.is_some() {
                return Err(Error::invalid("close HUD first"));
            }
            let requested = if input.trim_ascii() == b"null" {
                StatsLayout::default()
            } else {
                StatsLayout::parse(input).map_err(Error::invalid)?
            };
            let custom = requested.renderer_bytes() != StatsLayout::default().renderer_bytes();
            let presentation = if custom {
                Presentation::for_layout(requested)
            } else if streaming_updates::sources_enabled() {
                authorize(
                    peer,
                    &streaming_client_hud::MODULE,
                    method,
                    requested.renderer_bytes(),
                )?;
                Presentation::for_layout(requested)
            } else {
                None
            };
            let layout = presentation.as_ref().map_or(requested, |p| p.layout);
            let source = if custom {
                "custom"
            } else if presentation.is_some() {
                "selected"
            } else {
                "bundled"
            };
            *slot = Some(Hud {
                presentation,
                disabled: false,
            });
            json(object!({"source":source,"layout":layout.renderer_bytes()}))
        }
        "hud.format" => slot
            .as_mut()
            .ok_or_else(|| Error::invalid("open HUD first"))?
            .format(input),
        "hud.close" => {
            empty(input)?;
            *slot = None;
            json(())
        }
        _ => Err(Error::unsupported()),
    }
}
