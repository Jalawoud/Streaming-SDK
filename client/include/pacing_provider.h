#pragma once
#include <stddef.h>
#include "frame_timing.h"
#include "capture_clock.h"
#include "policy_stats.h"

typedef struct Policy Policy;

// Optional isolated provider export: streaming_pacing_display_v1. Called on
// the policy thread after open and on changes, before the next plan. Borrowed
// for the call only. Adaptive scheduling is independent of observed VRR.
enum {
  STREAMING_DISPLAY_ADAPTIVE = 1,
  STREAMING_DISPLAY_VRR_KNOWN = 2,
  STREAMING_DISPLAY_VRR_ACTIVE = 4,
  STREAMING_DISPLAY_GAMESCOPE = 8,
  STREAMING_DISPLAY_LIMITED = 16,
  STREAMING_DISPLAY_TEARING = 32,
};
typedef struct {
  uint32_t size, flags;
  uint32_t nominal_hz; // open() reference, possibly stream FPS when unknown
  uint32_t refresh_hz; // compositor feedback only, 0 when unavailable
} StreamingPacingDisplayV1;
typedef void (*StreamingPacingDisplayFnV1)(Policy *, const StreamingPacingDisplayV1 *);

// Fixed-refresh options for open(). Bit 0 preserves the original 0/1 pacing
// argument; bit 1 is retired. Bit 2 reports that the presenter owns the one-pending target.
enum {
  STREAMING_FIXED_PACING = 1 << 0,
  STREAMING_FIXED_ONE_PENDING = 1 << 2,
  // ABI capability, not a playback option: host understands present-window telemetry.
  STREAMING_ACCEPTS_DXGI_PRESENT_WINDOW = 1 << 3,
  // The host can distinguish bounded refresh estimates and HUD-only modeled samples.
  STREAMING_ACCEPTS_CAPTURE_BOUNDS = 1 << 4,
  // settings[1] still uses thousandths of a frame. Resolve it once using
  // the negotiated FPS, independently of subsequent source cadence changes.
  STREAMING_FIXED_BUFFER_TIME = 1 << 5,
  // At fixed refresh, plan() runs after the CPU has issued the draw.
  // The compositor cutoff and GPU completion still apply.
  STREAMING_FIXED_PREPARED = 1 << 6,
};

// Optional, borrowed for one plan_with_proposal call. The accompanying
// StreamingFrameMeta always describes the original picture. Flags are independent.
enum {
  STREAMING_TIMING_CADENCE = 1,      // target_us and source_period_us are valid
  STREAMING_TIMING_RECONSTRUCTED = 2 // intended_rtp is valid, including zero at wrap
};
typedef struct {
  uint32_t size, flags;
  uint64_t target_us;       // proposed QPC deadline for this existing present
  uint32_t source_period_us; // intended spacing, independent of deadline adjustments
  uint32_t intended_rtp;    // reconstructed picture phase, 90 kHz
} StreamingTimingProposalV1;

// Optional measurements for the last successful original commit. All times
// are microseconds. Match by (id, submitted_us), never by poll order. A proxy
// may return the previous completion with its next plan instead of issuing
// another synchronous call. These values must never drive presentation.
enum {
  STREAMING_DETAIL_ACTIVE = 1, STREAMING_DETAIL_VSYNC = 2, STREAMING_DETAIL_VRR = 4,
  STREAMING_DETAIL_POSSIBLE = 8, STREAMING_DETAIL_PACED = 16,
  STREAMING_DETAIL_REANCHORED = 32, STREAMING_DETAIL_VBLANK = 64,
  STREAMING_DETAIL_PLANNED = 128, STREAMING_DETAIL_JERK = 256, STREAMING_DETAIL_QUEUE = 512
};
typedef struct {
  uint64_t id, submitted_us;
  uint32_t rtp, flags;
  uint32_t queue_us, drawing_us, buffer_us, lateness_us, lead_us, host_jerk_us;
  int32_t correction_us, vblank_wait_us, trim_us, error_us;
} StreamingPacingDetailV1;

// video-pacing/1, C ABI. The DLL owns the opaque Policy and graph picture.
// All calls are on the presenter thread except draw_graph (HUD worker); join
// that worker before closing a session or releasing the module. Timestamps
// are QPC microseconds. Never pass C++ objects by value across this boundary.
typedef struct {
  uint32_t version, size;
  Policy *(*open)(int fps, int refresh, int adaptive, int scheduled, int vsync,
                  int fixed_options, const int32_t *settings);
  void (*close)(Policy *);
  void (*reset)(Policy *);
  uint64_t (*plan)(Policy *, const StreamingFrameMeta *, uint64_t, uint64_t, int *);
  void (*prepared)(Policy *, uint64_t, uint64_t);
  void (*commit)(Policy *, uint64_t, uint64_t, int, int, uint64_t);
  void (*feedback)(Policy *, uint64_t, uint64_t, uint32_t, uint32_t, uint64_t);
  void (*displayed)(Policy *, uint64_t, uint64_t, uint64_t);
  void (*disjoint)(Policy *);
  void (*capture_reader)(Policy *, StreamingCaptureClockReader);
  void (*capture_stats)(Policy *, uint64_t, StreamingCaptureStats *);
  void (*snapshot)(Policy *, uint64_t, StreamingPolicyStats *, char *, size_t);
  unsigned (*points)(Policy *, uint64_t, StreamingGraphFrame *, unsigned);
  const void *(*capture_graph)(Policy *, uint64_t);
  int (*draw_graph)(const void *, const StreamingGraphCanvas *);
  // Optional video-pacing/1 tail. Writes ordinary stats and returns 1 only
  // when the same matched DXGI samples also have a usable event window.
  int (*capture_stats_with_window)(Policy *, uint64_t, StreamingCaptureStats *, StreamingCaptureWindow *);
  // Optional replacement for plan when a timing proposal is available.
  // Return the proposed target to accept its cadence and wait budget, or
  // select another deadline. The presenter still enforces admission/spacing.
  // Reconstructed pictures have no measured or modeled capture instant.
  uint64_t (*plan_with_proposal)(Policy *, const StreamingFrameMeta *, uint64_t decoded_us,
                                 uint64_t now_us, int *latched, const StreamingTimingProposalV1 *);
  // Optional tail. Asynchronous GPU execution durations belong to a
  // completed original, never the current frame's CPU readiness timestamp.
  void (*gpu_service)(Policy *, uint64_t decode_us, uint64_t draw_us, uint64_t observed_us);
  // Zero retains the host's ordinary admission rule.
  uint64_t (*queue_horizon)(Policy *, uint64_t now_us);
  // Optional. Replace session counts with the current score window on
  // scheduled VRR. Leave the caller's fallback unchanged on other paths.
  void (*repaint_stats)(Policy *, StreamingRepaintStats *);
  // Optional scheduled VRR comparison. Call before preparing each real
  // picture. Zero leaves the original picture and deadline to ordinary VRR.
  int (*repair_needed)(Policy *);
  // Optional compact plan: split the last accepted frame's delay above
  // readiness into marginal adaptive and other scheduling time. The regular
  // snapshot and graph retain the input budget used for coverage.
  void (*effective_plan)(Policy *, StreamingPolicyStats *);
  // Optional rolling binary pacing statistics. No change to the /1 snapshot size.
  int (*score)(Policy *, uint64_t now_us, StreamingPacingScore *);
  // Optional timed FIFO. Absolute completion stamps for one retired original;
  // display_lead_us is the measured GPU-ready to WSI deadline requirement.
  void (*timed_ready)(Policy *, uint64_t id, uint64_t decode_end_us, uint64_t ready_us,
                      uint64_t display_lead_us, uint64_t observed_us);
  // Optional. Immediately after commit, return the intended interval for
  // this handoff, or zero when the provider broke the source sequence.
  uint64_t (*intended_interval)(Policy *);
  // Optional timed Vulkan clock. After plan(), read the smoothed source
  // slot before adding any reserve, presentation floor or recovery.
  uint64_t (*timed_slot)(Policy *);
  // Return 1 for an available record. Read only on the policy owner thread.
  int32_t (*detail)(Policy *, StreamingPacingDetailV1 *);
  // Optional liveSettings field. Same key/value encoding as provider_settings.h.
  // Queue or apply on the owner thread, returning 1 when accepted. Do no I/O.
  int32_t (*apply_setting)(Policy *, const char *key, const char *value);
} StreamingPacingV1;
static inline int streaming_pacing_has_apply_setting(const StreamingPacingV1 *p) {
  return p && p->size >= offsetof(StreamingPacingV1, apply_setting) + sizeof(p->apply_setting) && p->apply_setting;
}
static inline int streaming_pacing_has_detail(const StreamingPacingV1 *p) {
  return p && p->size >= offsetof(StreamingPacingV1, detail) + sizeof(p->detail) && p->detail;
}
static inline int streaming_pacing_has_timed_slot(const StreamingPacingV1 *p) {
  return p && p->size >= offsetof(StreamingPacingV1, timed_slot) + sizeof(p->timed_slot) && p->timed_slot;
}
static inline int streaming_pacing_has_intended_interval(const StreamingPacingV1 *p) {
  return p && p->size >= offsetof(StreamingPacingV1, intended_interval) + sizeof(p->intended_interval) &&
         p->intended_interval;
}
static inline int streaming_pacing_has_timed_ready(const StreamingPacingV1 *p) {
  return p && p->size >= offsetof(StreamingPacingV1, timed_ready) + sizeof(p->timed_ready) && p->timed_ready;
}
static inline int streaming_pacing_score(const StreamingPacingV1 *p, Policy *policy, uint64_t now, StreamingPacingScore *out) {
  return p && p->size >= offsetof(StreamingPacingV1, score) + sizeof(p->score) && p->score &&
         p->score(policy, now, out);
}
static inline void streaming_pacing_effective_plan(const StreamingPacingV1 *p, Policy *policy, StreamingPolicyStats *stats) {
  if (p && p->size >= offsetof(StreamingPacingV1, effective_plan) + sizeof(p->effective_plan) && p->effective_plan)
    p->effective_plan(policy, stats);
}
static inline int streaming_pacing_has_comparison(const StreamingPacingV1 *p) {
  return p && p->size >= offsetof(StreamingPacingV1, repair_needed) +
      sizeof(p->repair_needed) && p->repair_needed;
}
typedef const StreamingPacingV1 *(*StreamingGetPacingV1)(void);

static inline int streaming_pacing_compatible(const StreamingPacingV1 *p) {
  return p && p->version == 1 && p->size >= offsetof(StreamingPacingV1, capture_stats_with_window) && p->open && p->close &&
         p->reset && p->plan && p->prepared && p->commit && p->feedback &&
         p->displayed && p->disjoint && p->capture_reader && p->capture_stats &&
         p->snapshot && p->points && p->capture_graph && p->draw_graph;
}
static inline int streaming_pacing_has_capture_window(const StreamingPacingV1 *p) {
  return p && p->size >= offsetof(StreamingPacingV1, capture_stats_with_window) +
      sizeof(p->capture_stats_with_window) && p->capture_stats_with_window;
}
static inline int streaming_pacing_has_recovery(const StreamingPacingV1 *p) {
  return p && p->size >= offsetof(StreamingPacingV1, queue_horizon) +
      sizeof(p->queue_horizon) && p->gpu_service && p->queue_horizon;
}
static inline int streaming_pacing_has_proposal(const StreamingPacingV1 *p) {
  return p && p->size >= offsetof(StreamingPacingV1, plan_with_proposal) +
      sizeof(p->plan_with_proposal) && p->plan_with_proposal;
}
static inline int streaming_pacing_has_repaint_stats(const StreamingPacingV1 *p) {
  return p && p->size >= offsetof(StreamingPacingV1, repaint_stats) +
      sizeof(p->repaint_stats) && p->repaint_stats;
}
