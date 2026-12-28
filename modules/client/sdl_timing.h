#pragma once
#include "frame_timing.h"
#include "stream_stats.h"
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif
typedef struct SdlTiming SdlTiming;
SdlTiming *ml_timing_open(void);
void ml_timing_close(SdlTiming *);
void ml_timing_reset(SdlTiming *);
// For a timing trace without the HUD, pass a null history. Never export
// the uncorrelated host timestamp or substitute an estimated capture here.
typedef struct { uint64_t client_us, uncertainty_us; } StreamingCaptureSample;
StreamingCaptureSample ml_timing_submit(SdlTiming *, uint64_t id, uint64_t submit, const StreamingFrameMeta *meta);
void ml_timing_display(SdlTiming *, uint64_t id, uint64_t timestamp, uint64_t error, int hardware);
StreamingDisplayHud ml_feedback_display_hud(void *tracker, uint64_t now);
int ml_feedback_snapshot(void *tracker, uint64_t now, StreamingPolicyStats *stats, int32_t *flip,
                         StreamingRepaintStats *repaint, StreamingPacingScore *score);
typedef struct {
    uint64_t swaps, presented, pairs, evaluated_us;
    uint64_t retimed, misses;
    unsigned fifo_version;
    uint64_t matched_swaps, phase_misses;
} StreamingDisplayPacing;
StreamingDisplayPacing ml_feedback_display_pacing(void *tracker);
void ml_timing_compact(SdlTiming *, uint64_t now, const StreamingPolicyStats *, const StreamingPacingScore *,
                       const StreamingDisplayHud *displayHud, int32_t flip, StreamingCompactText *);
#ifdef __cplusplus
}
#endif
