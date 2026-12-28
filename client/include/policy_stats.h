#pragma once
#include <stdint.h>
#include "pacing_metric.h"
enum { STREAMING_CAPTURE_SUBMIT = 1, STREAMING_CAPTURE_DISPLAY = 2, STREAMING_CAPTURE_REFRESH_ESTIMATE = 3,
       STREAMING_CAPTURE_PRESENT_WINDOW = 4, STREAMING_CAPTURE_BOUNDED_REFRESH = 5,
       STREAMING_CAPTURE_MODELED_SUBMIT = 6, STREAMING_CAPTURE_MODELED_PRESENT = 7,
       STREAMING_CAPTURE_MODELED_RENDER = 8 }; // Modeled capture start, matched OS flip end
typedef struct {
  uint64_t median_us, p95_us, uncertainty_us, eligible, displayed;
  // Zero endpoint is unavailable. The second field was reserved (zero) in
  // older v1 providers. Zero still means no padding estimate.
  uint32_t endpoint, dxgi_queue_us_plus_one;
} StreamingCaptureStats;
// Percentile bounds over the same matched DXGI frames as StreamingCaptureStats.
typedef struct {
  uint64_t median_low_us, median_high_us, p95_low_us, p95_high_us;
} StreamingCaptureWindow;
// Read-only private C bindings. Keep the public SDK independent of C++ layout.
typedef struct {
  uint64_t applied_us, requested_us, cap_us, extra_us, target_us, samples;
  uint64_t coverage_frames, coverage_misses, coverage_window_us;
  // quality_ppm is duration-weighted. evaluated_us reports elapsed history.
  uint64_t goal_ppm, evaluated_us, quality_ppm, tolerance_us;
  uint64_t present_intervals, present_hitches, worst_added_us;
  uint32_t active, evidence_valid;
} StreamingPolicyStats;
// Separate from the fixed-size /1 snapshot. Signed change in score, in
// millionths of one full scale (10,000 ppm = one percentage point).
typedef struct {
  uint64_t submitted, reconstructed;
  int32_t gain_ppm;
  // 1 is motion accuracy vs RTP. 2 is handoff smoothness vs ordinary VRR.
  uint32_t score_valid;
} StreamingRepaintStats;
typedef struct {
  void *ctx;
  void (*label)(void *, const char *, int, int, uint32_t);
  void (*line)(void *, int, int, int, int, uint32_t, int);
} StreamingGraphCanvas;
// Bounded tail at feed cadence. Graph drawing uses the full original 240 frames.
typedef struct {
  uint64_t frame, submitted_us, target_interval_us, submit_interval_us, display_interval_us;
  uint64_t buffer_us, target_us, extra_us;
  int64_t network_offset_us, decode_offset_us, producer_offset_us;
  uint32_t valid, display_kind;
} StreamingGraphFrame;
// Optional video-pacing/1 extension. Raw exceedance counts for diagnostics.
typedef struct {
  uint64_t eligible, failed, unavoidable, worst_us, history_us, window_us, accepted, matched;
  uint32_t display; // matched presentation events; zero = accepted handoff estimate
} StreamingPacingScore;

static inline void streaming_publish_score(StreamingPolicyStats *p, const StreamingPacingScore *s, StreamingSeverity severity) {
    p->evaluated_us = s->eligible ? s->history_us : 0;
    p->quality_ppm = severity.duration_us ? (uint64_t)(1000000.5-1000000.*streaming_loss_fraction(severity)) : 0;
    // Never round an unmet goal or a non-perfect result up to the threshold.
    if (p->goal_ppm && p->quality_ppm >= p->goal_ppm && !streaming_severity_met(severity,p->goal_ppm))
        p->quality_ppm = p->goal_ppm-1;
    if (s->failed && p->quality_ppm == 1000000) --p->quality_ppm;
}
