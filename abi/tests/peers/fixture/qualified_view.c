// Independent video-draw/1 provider for the trusted compositor control.
#include "draw_provider.h"
#include <stdlib.h>

static void *start(const StreamingOpenV1 *info) {
    if (!info || info->size < sizeof(StreamingDrawOpenV1) || info->window ||
        info->width != 128 || info->height != 64) return NULL;
    const StreamingDrawOpenV1 *draw = (const StreamingDrawOpenV1 *)info;
    if (!draw->device || draw->backend != EXPECTED_BACKEND) return NULL;
    return calloc(1, sizeof(int));
}

static void reset(void *context) { *(int *)context = 0; }

static int32_t redraw(void *context, uint64_t now_us) {
    int *fired = context;
    if (*fired || now_us != 33334) return 0;
    *fired = 1;
    return 1;
}

static void viewport(void *context, StreamingViewportV1 *out) {
    if (!*(int *)context) return;
    out->source[0] = out->source[1] = .25f;
    out->source[2] = out->source[3] = .5f;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDrawMediaV1 table = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(table),
                 .id = "core.video-draw.qualified", .contract = "video-draw/1",
                 .open = start, .close = free, .reset = reset},
        .redraw = redraw, .viewport = viewport,
    };
    return &table.base;
}
