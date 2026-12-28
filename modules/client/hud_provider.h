#pragma once
#include <stdint.h>
#include <stddef.h>
#include "stream_stats.h"

// hud-presentation/1. All pointers are borrowed for one synchronous call.
// Providers must be reentrant and bounded. No allocation or ownership crosses
// this boundary. Return the byte length of a stats-layout/1 JSON document
// written to the supplied buffer, without a trailing NUL.
#ifndef STREAMING_HUD_PROVIDER
#define STREAMING_HUD_EXPORT
#elif defined(_WIN32)
#define STREAMING_HUD_EXPORT __declspec(dllexport)
#else
#define STREAMING_HUD_EXPORT __attribute__((visibility("default")))
#endif
typedef struct {
    uint32_t size, stats_size, width, height, fps;
    const char *codec;
    const StreamingStreamStats *stats;
} StreamingHudSampleV1;

// When a hosted viewer has a current delivery report, size covers this
// extension. Older formatters can still read the original sample prefix.
typedef struct {
    StreamingHudSampleV1 base;
    const StreamingRemoteStats *remote;
} StreamingHostedHudSampleV1;

// Prepopulated with the bundled presentation, including renderer-specific
// diagnostics. Keep 1..16 nonempty, NUL-terminated rows, one line each.
// The two compact fields may be empty and policy may contain line breaks.
typedef struct {
    uint32_t count;
    char text[16][256];
    char policy[448], latency[128];
} StreamingHudContentV1;

typedef int32_t (*StreamingHudFormatV1)(const void *sample, void *content);
#ifdef __cplusplus
extern "C" {
#endif
STREAMING_HUD_EXPORT size_t ml_hud_layout_v1(uint8_t *out, size_t capacity);
// Cast the two pointers to const StreamingHudSampleV1* and StreamingHudContentV1*.
// Return 1 to accept the edits. Return 0 to keep the bundled content.
STREAMING_HUD_EXPORT int32_t ml_hud_format_v1(const void *sample, void *content);
#ifdef __cplusplus
}
#endif
