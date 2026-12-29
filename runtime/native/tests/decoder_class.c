// Synthetic planar decoder. A second build advertises the legacy hardware
// capability without changing its callbacks. No GPU work occurs in this test.
#include "media_provider.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    StreamingFrameMeta meta;
    uint8_t marker;
} State;

static void *start(const StreamingOpenV1 *info) {
    return info && !info->window && info->width == 8 && info->height == 8
        ? calloc(1, sizeof(State)) : NULL;
}

static void reset(void *ctx) { ((State *)ctx)->marker = 0; }

static int32_t send_unit(void *ctx, const uint8_t *unit, size_t length, const StreamingFrameMeta *meta,
                         uint32_t idr, const StreamingPyroPacket *map, size_t count, uint32_t critical) {
    (void)map;
    State *state = ctx;
    if (!idr || !unit || !meta || count || critical || length != 2 || !unit[1]) return -1;
    state->marker = unit[1];
    state->meta = *meta;
    return 0;
}

static int32_t receive(void *ctx, uint8_t *image, size_t length, StreamingFrameMeta *meta) {
    State *state = ctx;
    if (!state->marker) return 0;
    if (!image || !meta || length != 96) return -1;
    memset(image, state->marker, 64);
    memset(image + 64, 128, 32);
    *meta = state->meta;
    reset(ctx);
    return 1;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 table = {
        .version = STREAMING_MEDIA_ABI, .size = sizeof(table),
        .id = "core.video-decode.class", .contract = "video-decode/1",
#ifdef CLAIM_HARDWARE
        .capabilities = STREAMING_HARDWARE_DECODER,
#endif
        .open = start, .close = free, .reset = reset, .send = send_unit, .receive = receive,
    };
    return &table;
}
