// Independent video-draw/1 provider. The viewer owns the sampling program,
// video planes and output target in both isolated and trusted execution.
#include "draw_provider.h"
#include <stdlib.h>

static int level(const char *text, unsigned max, uint32_t *out) {
    if (!text || !*text) return 0;
    unsigned value = 0;
    while (*text) {
        if (*text < '0' || *text > '9') return 0;
        value = value * 10 + (unsigned)(*text++ - '0');
        if (value > max) return 0;
    }
    *out = value;
    return 1;
}

STREAMING_MEDIA_EXPORT int32_t streaming_apply_setting_v1(void *context,
                                                          const char *key, const char *value) {
    StreamingEffectPlanV1 *plan = context;
    if (!plan || !key || !value) return 0;
    if (!strcmp(key, "deband")) return level(value, 16, &plan->deband);
    if (!strcmp(key, "dither")) return level(value, 2, &plan->dither);
    if (strcmp(key, "sharp") || (strcmp(value, "true") && strcmp(value, "false"))) return 0;
    plan->scale = !strcmp(value, "true") ? STREAMING_SCALE_SHARP_BILINEAR : STREAMING_SCALE_LINEAR;
    return 1;
}

static void *configure(const StreamingOpenV1 *info) {
    if (!info || info->size < sizeof(StreamingDrawOpenV1) || info->window) return NULL;
    const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)info;
    if (open->device || open->backend != STREAMING_DRAW_PLANNING) return NULL;
    StreamingEffectPlanV1 plan = {.size = sizeof(plan)};
    const char *keys[] = {"sharp", "deband", "dither"};
    for (unsigned i = 0; i < sizeof(keys)/sizeof(*keys); ++i) {
        if (!streaming_apply_setting_v1(&plan, keys[i], streaming_setting(info->settings, keys[i])))
            return NULL;
    }
    StreamingEffectPlanV1 *instance = (StreamingEffectPlanV1 *)malloc(sizeof(plan));
    if (instance) *instance = plan;
    return instance;
}

static int32_t propose(void *context, StreamingEffectPlanV1 *out) {
    if (!out || out->size < sizeof(*out)) return -1;
    *out = *(const StreamingEffectPlanV1 *)context;
    return 0;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDrawPlanV1 api = {
        .draw.base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(api),
                      .id = "core.video-draw.plan", .contract = "video-draw/1",
                      .capabilities = STREAMING_DRAW_PLAN, .open = configure, .close = free},
        .plan = propose,
    };
    return &api.draw.base;
}
