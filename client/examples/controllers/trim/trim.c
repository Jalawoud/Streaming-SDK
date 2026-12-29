/* A session hook with no controller provider, device or transport channel.
 * Offer one confirmed adjustment for a small deflection on either stick. */
#include "../../viewer/viewer.h"
#include <stdio.h>

typedef struct {
    unsigned radius;
    int done;
} Trim;

static void *start(const StreamingOpenV1 *info) {
    return info ? calloc(1, sizeof(Trim)) : NULL;
}

static int32_t sample(void *p, uint64_t now, StreamingProposalV1 *request,
                      uint8_t *out, uint32_t capacity) {
    (void)now;
    Trim *trim = p;
    if (trim->done) return STREAMING_HOOK_IDLE;
    if (!trim->radius)
        return propose(request, out, capacity, 1, "{\"op\":\"snapshot\"}");
    char plan[96];
    int count = snprintf(plan, sizeof(plan),
                         "{\"op\":\"controller\",\"deadzone\":%u,\"rumble\":40}", trim->radius);
    if (count <= 0 || (size_t)count >= sizeof(plan)) return STREAMING_HOOK_IDLE;
    return propose(request, out, capacity, 2, plan);
}

static void result(void *p, uint32_t tag, int32_t accepted, const uint8_t *data, size_t n) {
    Trim *trim = p;
    if (!accepted || tag != 1) {
        trim->done = 1;
        return;
    }
    View pad = field(reply(data, n), "controller");
    uint64_t left = number(field(pad, "left"));
    uint64_t right = number(field(pad, "right"));
    if (left && left <= 15) trim->radius = (unsigned)left + 5;
    if (right && right <= 15 && right + 5 > trim->radius) trim->radius = (unsigned)right + 5;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingSessionHooksV1 hook = {
        .base = {.version=1, .size=sizeof(hook), .id="core.session-hooks.trim",
                 .contract="session-hooks/1", .open=start, .close=free},
        .poll=sample, .result=result
    };
    return &hook.base;
}
