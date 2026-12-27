use crate::ffi::*;
use std::ffi::{CStr, c_char};

pub(crate) fn identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

pub(crate) fn stream(s: &vs_stream) -> bool {
    matches!(s.codec, VS_H264..=VS_PYROWAVE)
        && matches!(s.bit_depth, 8 | 10)
        && matches!(s.chroma, 420 | 444)
        && s.flags & !(VS_RESUMING | VS_HDR_REQUESTED | VS_AUDIO | VS_CONTROLLER | VS_HAPTICS_PCM)
            == 0
}

pub(crate) fn text(array: &[c_char]) -> Option<&str> {
    // SAFETY: c_char is one byte and both signednesses have the same alignment.
    let bytes = unsafe { std::slice::from_raw_parts(array.as_ptr().cast(), array.len()) };
    CStr::from_bytes_until_nul(bytes).ok()?.to_str().ok()
}

fn preference(value: &str) -> bool {
    match value.split_once('/') {
        None => identifier(value),
        Some((provider, backend)) => identifier(provider) && identifier(backend),
    }
}

pub(crate) fn plan(p: &vs_plan) -> bool {
    let absent = |bit| p.fields & bit == 0;
    let known = VS_PREFER_ENCODER
        | VS_RUMBLE_PERCENT
        | VS_HAPTICS_PERCENT
        | VS_STICK_DEADZONE
        | VS_INVERT_LEFT_Y
        | VS_INVERT_RIGHT_Y;
    p.fields & !known == 0
        && (absent(VS_RUMBLE_PERCENT) || p.rumble_percent <= 100)
        && (absent(VS_HAPTICS_PERCENT) || p.haptics_percent <= 100)
        && (absent(VS_STICK_DEADZONE) || p.stick_deadzone <= 32767)
        && (absent(VS_INVERT_LEFT_Y) || p.invert_left_y <= 1)
        && (absent(VS_INVERT_RIGHT_Y) || p.invert_right_y <= 1)
        && (absent(VS_PREFER_ENCODER) || text(&p.prefer_encoder).is_some_and(preference))
}

fn log_safe(array: &[c_char]) -> bool {
    text(array).is_some_and(|s| {
        !s.trim().is_empty()
            && !s
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    })
}

pub(crate) fn outcome(status: vs_status, o: &vs_outcome) -> bool {
    if o.has_audit_id > 1 || !(VS_OK..=VS_DENIED).contains(&status) {
        return false;
    }
    match (status, o.action) {
        (VS_OK, VS_FULFILLED) => o.reason[0] == 0 && o.effect[0] == 0 && o.has_audit_id == 0,
        (VS_OK, VS_DEGRADED | VS_FALLBACK) | (VS_INVALID..=VS_DENIED, VS_FAILURE) => {
            log_safe(&o.reason) && log_safe(&o.effect)
        }
        _ => false,
    }
}

// The final row need not contain padding. Use u64 for row arithmetic
// even on 32-bit hosts and never wrap a dimension when validating it.
fn fits(plane: &vs_plane, bytes: u64, rows: u64) -> bool {
    let stride = u64::from(plane.stride);
    stride >= bytes && stride * (rows - 1) + bytes <= plane.size as u64
}

fn raw_cpu(m: &vs_media, planes: &[vs_plane]) -> bool {
    let (w, h) = (u64::from(m.width), u64::from(m.height));
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    match (m.format, planes) {
        (VS_RGBA8 | VS_BGRA8 | VS_RGB10A2 | VS_BGR10A2, [p]) => fits(p, 4 * w, h),
        (VS_RGBA16_FLOAT, [p]) => fits(p, 8 * w, h),
        (VS_NV12, [y, uv]) => fits(y, w, h) && fits(uv, 2 * cw, ch),
        (VS_P010, [y, uv]) => fits(y, 2 * w, h) && fits(uv, 4 * cw, ch),
        (VS_I420, [y, u, v]) => fits(y, w, h) && fits(u, cw, ch) && fits(v, cw, ch),
        (VS_I420P10, [y, u, v]) => fits(y, 2 * w, h) && fits(u, 2 * cw, ch) && fits(v, 2 * cw, ch),
        (VS_I444, [_, _, _]) => planes.iter().all(|p| fits(p, w, h)),
        (VS_I444P10, [_, _, _]) => planes.iter().all(|p| fits(p, 2 * w, h)),
        _ => false,
    }
}

/// # Safety
/// For an in-range count and non-null pointer, the caller provides a live
/// array containing that many initialized plane descriptors.
pub(crate) unsafe fn media(m: &vs_media) -> bool {
    if m.planes.is_null() || !(1..=VS_MAX_PLANES as usize).contains(&m.plane_count) {
        return false;
    }
    let planes = unsafe { std::slice::from_raw_parts(m.planes, m.plane_count) };
    if m.storage != VS_DMABUF && m.modifier != 0 {
        return false;
    }
    if m.storage == VS_CPU {
        if !planes.iter().all(|p| {
            !p.data.is_null()
                && p.size > 0
                && p.size <= isize::MAX as usize
                && p.handle == 0
                && p.offset == 0
        }) {
            return false;
        }
    } else if !planes.iter().all(|p| p.data.is_null() && p.size == 0) {
        return false;
    }
    if m.kind != VS_RAW_VIDEO {
        if m.storage != VS_CPU
            || planes.len() != 1
            || planes[0].stride != 0
            || m.width != 0
            || m.height != 0
        {
            return false;
        }
        return match m.kind {
            VS_OPUS => m.flags == 0 && m.format == 0,
            VS_CODED_VIDEO => {
                (VS_H264..=VS_PYROWAVE).contains(&m.format)
                    && m.flags & !(VS_KEYFRAME | VS_AFTER_INVALIDATION) == 0
            }
            _ => false,
        };
    }
    if m.width == 0 || m.height == 0 || m.flags != 0 {
        return false;
    }
    match m.storage {
        VS_CPU => raw_cpu(m, planes),
        VS_DMABUF => {
            m.format != 0
                && planes.iter().all(|p| {
                    p.handle <= i32::MAX as u64
                        && p.offset <= u32::MAX as u64
                        && p.stride != 0
                        && p.acquire_fence >= -1
                })
        }
        VS_D3D11 | VS_CV_PIXEL_BUFFER | VS_AHARDWAREBUFFER => {
            let p = &planes[0];
            planes.len() == 1
                && (VS_RGBA8..=VS_I444P10).contains(&m.format)
                && p.stride == 0
                && p.handle != 0
                && p.handle <= usize::MAX as u64
                && (p.offset == 0 || (m.storage == VS_D3D11 && p.offset <= u32::MAX as u64))
        }
        _ => false,
    }
}
