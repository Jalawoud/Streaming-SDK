// This independent policy contributes sharp scaling and mild debanding.
// All providers in a cooperating plan keep their own activation and state.
#include "draw_provider.h"
#include <stdlib.h>

static void *start(const StreamingOpenV1 *info) {
    if (!info || info->size < sizeof(StreamingDrawOpenV1) || info->window) return NULL;
    const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)info;
    if (open->device || open->backend != STREAMING_DRAW_PLANNING) return NULL;
    return malloc(1);
}

static int32_t propose(void *context, StreamingEffectPlanV1 *out) {
    if (!context || !out || out->size < sizeof(*out)) return -1;
    out->scale = STREAMING_SCALE_SHARP_BILINEAR;
    out->deband = 4;
    out->dither = 0;
    return 0;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDrawPlanV1 api = {
        .draw.base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(api),
                      .id = "core.video-draw.upscale", .contract = "video-draw/1",
                      .capabilities = STREAMING_DRAW_PLAN, .open = start, .close = free},
        .plan = propose,
    };
    return &api.draw.base;
}
