// Deliberately non-conforming records for the plan validator. A normal
// open verifies that the broker never lends an application device.
#include "draw_provider.h"
#include <stdlib.h>

static void *configure(const StreamingOpenV1 *base) {
    if (!base || base->size < sizeof(StreamingDrawOpenV1) || base->window) return NULL;
    const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)base;
    if (open->device || open->backend != STREAMING_DRAW_PLANNING) return NULL;
    const char *test = streaming_setting(base->settings, "test");
    if (!test || !test[0] || test[1]) return NULL;
    char *instance = malloc(1);
    if (instance) *instance = *test;
    return instance;
}
static int32_t plan(void *context, StreamingEffectPlanV1 *out) {
    if (!out || out->size != sizeof(*out)) return -1;
    switch (*(const char *)context) {
    case '0': out->scale = 1; break;
    case '1': out->size = sizeof(*out) - 1; break;
    case '2': out->scale = 2; break;
    case '3': out->deband = 17; break;
    case '4': out->dither = 3; break;
    case '5': return -1;
    case '6': _Exit(7); // isolated worker fixture only
    default: return -1;
    }
    return 0;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDrawPlanV1 api = {
        .draw.base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(api),
            .id = "core.video-draw.check", .contract = "video-draw/1",
            .capabilities = STREAMING_DRAW_PLAN, .open = configure, .close = free},
        .plan = plan,
    };
    return &api.draw.base;
}
