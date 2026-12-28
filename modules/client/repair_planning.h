#pragma once
#include <stdio.h>
#include "pacing_provider.h"
#include "repair_provider.h"
#include "qt-vrr/app/streaming/video/ffmpeg-renderers/pacer/vrr/scheduledlead.h"

static inline StreamingPolicyStats streaming_log_pacing_stats(const StreamingPacingV1 *api, Policy *policy, StreamingPolicyStats stats, int enabled) {
  if (!stats.evaluated_us) return stats;
  char detail[160] = "";
  if (!enabled) snprintf(detail, sizeof detail, ", FSR off");
  else if (streaming_pacing_has_repaint_stats(api)) {
    StreamingRepaintStats repaint = {0, 0, 0, 0};
    api->repaint_stats(policy, &repaint);
    if (repaint.score_valid && repaint.submitted)
      snprintf(detail, sizeof detail, ", shader passes %llu/%llu (%.2f%%), %s %+.4f pp",
               (unsigned long long)repaint.reconstructed, (unsigned long long)repaint.submitted,
               100. * repaint.reconstructed / repaint.submitted,
               repaint.score_valid==2 ? "estimated smoothness vs ordinary VRR" : "motion vs RTP",
               repaint.gain_ppm / 10000.);
  }
  fprintf(stderr, "[judder] pacing score %.4f%% over %.3f s, goal %.2f%%, tolerance %llu us%s\n",
          stats.quality_ppm / 10000., stats.evaluated_us / 1e6, stats.goal_ppm / 10000.,
          (unsigned long long)stats.tolerance_us, detail);
  return stats;
}

static inline StreamingPolicyStats streaming_log_repair_score(const StreamingPacingV1 *api, Policy *policy, uint64_t now, int enabled) {
  StreamingPolicyStats stats;
  api->snapshot(policy, now, &stats, NULL, 0);
  return streaming_log_pacing_stats(api, policy, stats, enabled);
}

// The native presenter and the combined SDK request must offer the same
// cadence and phase, including at the deadline and refresh boundaries.
static inline StreamingTimingProposalV1 streaming_repair_proposal(int result, uint32_t phase, uint64_t now,
    uint64_t refresh, uint64_t target, uint32_t period) {
  StreamingTimingProposalV1 proposal = {sizeof(StreamingTimingProposalV1), 0, 0, 0, 0};
  if (result == 1) {
    proposal.flags |= STREAMING_TIMING_RECONSTRUCTED;
    proposal.intended_rtp = phase;
  }
  if ((result == 0 || result == 1) && target > now &&
      target - now <= STREAMING_VRR_QUEUE_HORIZON_US && period > refresh && period <= 25000) {
    proposal.flags |= STREAMING_TIMING_CADENCE;
    proposal.target_us = target;
    proposal.source_period_us = period;
  }
  return proposal;
}

// Presenter-side bridge. Call exactly one planner, even if the proposal is
// declined. Only an accepted cadence may extend the presenter's wait budget.
static inline uint64_t streaming_plan_repair(const StreamingPacingV1 *api, Policy *policy,
    const StreamingFrameMeta *frame, uint64_t decoded, uint64_t now, int *latch,
    int result, uint32_t phase, uint64_t refresh, StreamingRepairScheduleV1 *schedule) {
  StreamingTimingProposalV1 proposal = streaming_repair_proposal(result, phase, now, refresh,
                                                  schedule->target_us, schedule->source_period_us);
  schedule->source_period_us = proposal.source_period_us;
  if (!proposal.flags) return api->plan(policy, frame, decoded, now, latch);
  if (streaming_pacing_has_proposal(api)) {
    uint64_t target = api->plan_with_proposal(policy, frame, decoded, now, latch, &proposal);
    if (target != proposal.target_us) schedule->source_period_us = 0;
    return target;
  }

  // Existing /1 providers see the reconstructed phase and the same deadline
  // override they received before the optional callback was introduced.
  StreamingFrameMeta timed = *frame;
  if (result == 1) {
    timed.tags[1] = phase;
    timed.capture_host_us = timed.modeled_lead_us = 0;
  }
  uint64_t target = api->plan(policy, &timed, decoded, now, latch);
  return proposal.target_us ? proposal.target_us : target;
}
