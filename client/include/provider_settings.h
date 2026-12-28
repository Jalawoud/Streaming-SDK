#pragma once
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
