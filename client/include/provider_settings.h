#pragma once
#include <stdint.h>
#include <string.h>

typedef struct {
  const char *key, *value; // UTF-8 choice, decimal integer or true/false
} StreamingSettingV1;

static inline const char *streaming_setting(const StreamingSettingV1 *settings, const char *key) {
  for (; settings && settings->key; ++settings)
    if (!strcmp(key, settings->key)) return settings->value;
  return NULL;
}

// Optional video-pacing/1 export streaming_configure_pacing_v1, called once before
// open when the binding declares settings. Copy borrowed values. Return 0 on success.
typedef int (*StreamingConfigurePacingV1)(const StreamingSettingV1 *settings);

// Optional video-pacing/1 export streaming_pacing_adjustment_v1. An isolated
// wrapper can declare a constant delay instead of receiving another worker's
// function table. This runs once during selection with the approved direct
// dependency and the wrapper's own settings. Return 1 for a complete plan or
// 0 to decline. version is null for unversioned dependencies. No frame data,
// device handles, callbacks or timing-thread IPC are needed by this wrapper.
// The presenter preserves zero and proposal-owned deadlines, and ignores an
// adjustment that would exceed its queue horizon or the combined delay cap.
#define STREAMING_PACING_MAX_DELAY_US UINT32_C(8000)
#define STREAMING_PACING_HORIZON_US UINT64_C(40000)
typedef struct {
  uint32_t size, delay_us;
} StreamingPacingAdjustmentV1;
typedef int32_t (*StreamingPacingAdjustmentPlanV1)(const char *id, const char *version,
    const StreamingSettingV1 *settings, StreamingPacingAdjustmentV1 *out);

// Optional export streaming_apply_setting_v1 for video-filter/1 and
// video-draw/1. Declare editable keys in liveSettings (a subset of settings).
// Runs on the context owner with no other call in flight. Copy the value,
// do no I/O, and return 1 when applied or 0 if it cannot be applied live.
// Settings may be saved for the next stream even when live application fails.
typedef int (*StreamingApplySettingV1)(void *context, const char *key, const char *value);
