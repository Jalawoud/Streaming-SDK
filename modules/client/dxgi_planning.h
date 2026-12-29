#pragma once
#include "repair_planning.h"
#include "core-repair/wire.h"

// Private, stack-owned extension for the two embedded policies. The native
// repair ABI always sees just StreamingDxgiRepairFrameV1. No pointers cross IPC.
typedef struct {
  uint64_t target;
  int latch, planned;
} StreamingDxgiDeadline;

typedef struct StreamingDxgiBatch {
  StreamingDxgiRepairFrameV1 input;
  uint64_t decoded, now, refresh;
  StreamingDxgiDeadline *deadline;
  int (*run)(const struct StreamingDxgiBatch *, void *, const RepairRequest *, RepairDecision *);
} StreamingDxgiBatch;

typedef struct {
  StreamingPolicyStats stats;
  StreamingCaptureStats capture;
  StreamingCaptureWindow window;
  int have_window, defer_graph;
  const void *picture;
} StreamingDxgiPanel;

#ifdef __cplusplus
extern "C" {
#endif
void streaming_pacing_bind_batch(StreamingDxgiBatch *batch, const StreamingPacingV1 *api, Policy *policy);
uint64_t streaming_pacing_plan_during(const StreamingPacingV1 *api, Policy *policy, const StreamingFrameMeta *frame,
    uint64_t decoded, uint64_t now, int *latch, void (*run)(void *), void *context);
int streaming_pacing_panel(const StreamingPacingV1 *api, Policy *policy, uint64_t now, char *text,
                    size_t size, int graph, StreamingDxgiPanel *out);
#ifdef __cplusplus
}
#endif

// A graph-only refresh still goes straight to capture_graph. The combined
// query is for callers that already need both statistics reads.
static inline StreamingDxgiPanel streaming_dxgi_read_panel(const StreamingPacingV1 *api, Policy *policy,
    uint64_t now, char *text, size_t size, int graph) {
#ifdef __cplusplus
  StreamingDxgiPanel result{};
#else
  StreamingDxgiPanel result = {0};
#endif
  if (text && size) text[0] = 0;
  if (!api) return result;
#ifdef STREAMING_DXGI_BROKER
  if (streaming_pacing_panel(api, policy, now, text, size, graph, &result)) return result;
#endif
  api->snapshot(policy, now, &result.stats, text, size);
  if (text && size && streaming_pacing_has_capture_window(api))
    result.have_window = api->capture_stats_with_window(policy, now, &result.capture, &result.window);
  else
    api->capture_stats(policy, now, &result.capture);
  // Native providers capture after the score and repaint queries.
  result.defer_graph = graph;
  return result;
}

static inline uint64_t streaming_dxgi_finish_plan(const StreamingPacingV1 *api, Policy *policy,
    const StreamingDxgiBatch *batch, int result, uint32_t phase, int *latch, StreamingRepairScheduleV1 *schedule) {
  const StreamingDxgiDeadline *deadline = batch->deadline;
  if (!deadline->planned)
    return streaming_plan_repair(api, policy, batch->input.base.frame, batch->decoded, batch->now,
                          latch, result, phase, batch->refresh, schedule);
  // The repair callback independently checked the serial, timing bounds and
  // retained pictures before applying the shader. Discard a rejected batch.
  if (result < 0) {
    *latch = 0;
    schedule->source_period_us = 0;
    return 0;
  }
  *latch = deadline->latch;
  const StreamingTimingProposalV1 proposal = streaming_repair_proposal(result, phase, batch->now,
      batch->refresh, schedule->target_us, schedule->source_period_us);
  schedule->source_period_us = deadline->target == proposal.target_us ? proposal.source_period_us : 0;
  return deadline->target;
}
