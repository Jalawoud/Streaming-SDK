#pragma once

// Backend-private ml_dxgi_open argument; matches video::Ullm in Rust.
enum { STREAMING_ULLM_OFF, STREAMING_ULLM_SCHEDULED, STREAMING_COMPOSITION_CONTROL = 3 };

typedef enum {
  STREAMING_DXGI_FIXED,
  STREAMING_DXGI_VRR_GUARDED,
  STREAMING_DXGI_VRR_TEARING,
  STREAMING_COMPOSITION_VRR,
  STREAMING_COMPOSITION_FIXED,
} StreamingPresentMode;

static inline int streaming_mode_uses_vrr(StreamingPresentMode mode) {
  return mode == STREAMING_DXGI_VRR_GUARDED || mode == STREAMING_DXGI_VRR_TEARING || mode == STREAMING_COMPOSITION_VRR;
}

// Report a rate limit only if the same output would select scheduled VRR
// below refresh. A failed Composition open is a separate fallback.
static inline int streaming_ullm_rate_limit_hz(int vrr, int ultra_low_latency, int vsync, int fps,
    int refresh, int tearing, int matched, int composition) {
  return vrr && ultra_low_latency == STREAMING_ULLM_SCHEDULED && vsync && tearing && matched &&
      composition && refresh > 1 && fps >= refresh ? refresh : 0;
}

// Prefer the requested VRR path, but qualify fixed-refresh ULLM independently.
// Neither path overrides an unmatched output or a stream faster than the display.
static inline StreamingPresentMode streaming_present_mode(int vrr, int ultra_low_latency, int vsync, int fps,
    int refresh, int tearing, int matched, int guarded, int composition) {
  if (!matched || fps <= 0 || fps > refresh) return STREAMING_DXGI_FIXED;
  if (!vsync) return vrr && tearing ? STREAMING_DXGI_VRR_TEARING : STREAMING_DXGI_FIXED;
  if (vrr && tearing) {
    if (composition && fps < refresh) return STREAMING_COMPOSITION_VRR;
    if (guarded) return STREAMING_DXGI_VRR_GUARDED;
  }
  return (ultra_low_latency == STREAMING_ULLM_SCHEDULED || ultra_low_latency == STREAMING_COMPOSITION_CONTROL)
      && composition ? STREAMING_COMPOSITION_FIXED : STREAMING_DXGI_FIXED;
}
