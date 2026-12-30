#include "provider_extensions.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint32_t count;
    StreamingPadSnapshotV1 last;
} LegacyProvider;

static void *open_provider(const StreamingOpenV1 *info) {
    return info && info->size >= sizeof(*info) ? calloc(1, sizeof(LegacyProvider)) : NULL;
}

static void close_provider(void *context) { free(context); }

static int32_t controllers(void *context, StreamingControllerV1 *out, uint32_t capacity) {
    (void)context;
    (void)out;
    (void)capacity;
    return 0;
}

static const StreamingMediaV1 api = {
    .version = STREAMING_MEDIA_ABI,
    .size = sizeof(StreamingMediaV1),
    .id = "test.controller-source.legacy-telemetry",
    .contract = "controller-source/1",
    .open = open_provider,
    .close = close_provider,
    .controllers = controllers,
};

const StreamingMediaV1 *legacy_provider_table(void) { return &api; }

STREAMING_MEDIA_EXPORT void streaming_pad_telemetry_v1(
    void *context, const StreamingPadSnapshotV1 *samples, uint32_t count) {
    LegacyProvider *provider = context;
    if (!provider) return;
    provider->count = 0;
    memset(&provider->last, 0, sizeof(provider->last));
    if (!samples || count > 16) return;
    for (uint32_t i = 0; i < count; ++i) {
        if (!samples[i].token || samples[i].slot >= 16) continue;
        provider->last = samples[i];
        provider->count++;
    }
}

uint32_t legacy_provider_count(const void *context) {
    return context ? ((const LegacyProvider *)context)->count : 0;
}

int32_t legacy_provider_last(const void *context, StreamingPadSnapshotV1 *out) {
    if (!context || !out || !((const LegacyProvider *)context)->count) return 0;
    *out = ((const LegacyProvider *)context)->last;
    return 1;
}
