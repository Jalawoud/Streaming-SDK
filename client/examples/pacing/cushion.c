// The version 1 binding explicitly wraps core.vrr. Graph-aware clients also
// require the policy to opt into stacking. The host checks the final deadline.
#include <stdlib.h>
#include "pacing_provider.h"
#include "plugin_api.h"
#include "provider_settings.h"
#include "support_provider.h"

#ifdef _WIN32
#define EXPORT __declspec(dllexport)
#else
#define EXPORT __attribute__((visibility("default")))
#endif

static const StreamingPacingV1 *vrr;
static Policy *policy; // of core.vrr, which outlives this plugin's session
static uint64_t cushion_us = 1000;
static char release[129];

// A dependency without native exports still supplies its exact release.
// Copy its metadata during the callback. Do not retain the borrowed entry.
EXPORT int32_t streaming_bind_apis_v1(const char *contract, const StreamingCoreV1 *core,
                                     const StreamingImportV1 *imports, uint32_t count) {
  if (strcmp(contract, "video-pacing/1") || !core || core->version != 1 ||
      core->size < sizeof(*core) || !core->frame_clock_us) return -1;
  release[0] = '\0';
  if (!count) return 0; // linked application callbacks can use streaming_support_v1 only
  if (count != 1 || !imports || imports->size < sizeof(*imports) || imports->table || !imports->release ||
      !imports->release[0] || strlen(imports->release) >= sizeof(release)) return -1;
  memcpy(release, imports->release, strlen(imports->release) + 1);
  return 0;
}

EXPORT int32_t streaming_support_v1(const char *contract, const StreamingSupportedV1 *next, uint32_t count) {
  (void)contract;
  const StreamingSupportedV1 *behind = streaming_supported(next, count, 0);
  if (count != 1 || !behind || !behind->table) return -1;
  vrr = (const StreamingPacingV1 *)behind->table;
  policy = (Policy *)behind->context;
  return 0;
}
EXPORT int streaming_configure_pacing_v1(const StreamingSettingV1 *settings) {
  const char *value = streaming_setting(settings, "cushion_us");
  if (value) cushion_us = strtoull(value, NULL, 10);
  return 0;
}
// The isolated form needs only the resolved dependency and settings. Delay
// arithmetic runs in the presenter with no calls to the worker at frame time.
EXPORT int32_t streaming_pacing_adjustment_v1(const char *id, const char *version,
    const StreamingSettingV1 *settings, StreamingPacingAdjustmentV1 *out) {
  if (!id || !*id || !version || !release[0] || strcmp(release, version) ||
      streaming_configure_pacing_v1(settings) || cushion_us > STREAMING_PACING_MAX_DELAY_US)
    return 0;
  *out = (StreamingPacingAdjustmentV1){sizeof(*out), (uint32_t)cushion_us};
  return 1;
}
static Policy *start(int fps, int refresh, int adaptive, int scheduled, int vsync, int fixed, const int32_t *settings) {
  (void)fps; (void)refresh; (void)adaptive; (void)scheduled; (void)vsync; (void)fixed; (void)settings;
  return vrr ? policy : NULL; // no state of its own, and no use without core.vrr
}
static void finish(Policy *p) { (void)p; vrr = NULL; }
static void lose_sync(Policy *p) { (void)p; }

static uint64_t plan(Policy *p, const StreamingFrameMeta *frame, uint64_t decoded, uint64_t now, int *latched) {
  const uint64_t target = vrr->plan(p, frame, decoded, now, latched);
  return target ? target + cushion_us : 0;
}
static uint64_t plan_with_proposal(Policy *p, const StreamingFrameMeta *frame, uint64_t decoded, uint64_t now, int *latched,
                                   const StreamingTimingProposalV1 *proposal) {
  if (!streaming_pacing_has_proposal(vrr)) return plan(p, frame, decoded, now, latched);
  const uint64_t target = vrr->plan_with_proposal(p, frame, decoded, now, latched, proposal);
  // FSR Frame Smoothing already chose this one. Another time would undo it.
  return !target || target == proposal->target_us ? target : target + cushion_us;
}

EXPORT const StreamingPacingV1 *streaming_get_pacing_v1(void) {
  static const StreamingPacingV1 table = {
    .version = 1, .size = sizeof(table), .open = start, .close = finish, .reset = lose_sync,
    .plan = plan, .plan_with_proposal = plan_with_proposal,
  };
  return &table;
}
