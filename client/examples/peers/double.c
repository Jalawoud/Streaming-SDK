// A dedicated session hook uses example.meter.double when approved. Each
// subsequent proposal requires the exact, correlated previous response.
#include "session_hooks.h"
#include <stdlib.h>
#include <string.h>

typedef struct { unsigned step, pending, result; } State;

static void *start(const StreamingOpenV1 *info) {
    if (!info || info->window) return NULL;
    return calloc(1, sizeof(State));
}
static void connected(void *context, const uint8_t *bytes, size_t size) {
    State *s = context;
    if (!bytes || !size || size >= 512) return;
    char text[512];
    memcpy(text, bytes, size);
    text[size] = 0;
    if (!strcmp(text, "{\"peer\":null}")) {
        s->result = 21 * 2 * 2 * 2;
        return;
    }
    // The host fixes the identity and checks the requested version.
    if (strstr(text, "\"interface\":\"example.meter\"") &&
        strstr(text, "\"method\":\"double\"") &&
        !strstr(text, "\"server\"") && !strstr(text, "\"app\"")) s->step = 1;
}
static int32_t poll(void *context, uint64_t now, StreamingProposalV1 *proposal,
                    uint8_t *out, uint32_t capacity) {
    State *s = context;
    (void)now;
    if (!s->step || s->pending || s->result || capacity < 2) return STREAMING_HOOK_IDLE;
    const char *input[] = {"", "21", "42", "84"};
    memcpy(out, input[s->step], 2);
    s->pending = 100 + s->step;
    *proposal = (StreamingProposalV1){s->pending, 0, 2};
    return STREAMING_HOOK_PEER;
}
static void result(void *context, uint32_t tag, int32_t accepted,
                   const uint8_t *bytes, size_t size) {
    State *s = context;
    const char *expected[] = {"", "42", "84", "168"};
    if (!s->step || !s->pending || tag != s->pending || !accepted ||
        !bytes || strlen(expected[s->step]) != size ||
        memcmp(bytes, expected[s->step], size)) {
        s->result = 21 * 2 * 2 * 2;
        return;
    }
    s->pending = 0;
    if (s->step == 3) s->result = 168;
    else ++s->step;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingSessionHooksV1 hook = {
        .base = {.version=STREAMING_MEDIA_ABI, .size=sizeof(hook),
                 .contract="session-hooks/1", .id="core.session-hooks.double",
                 .open=start, .close=free},
        .connected=connected, .poll=poll, .result=result
    };
    return !strcmp(contract, hook.base.contract) ? &hook.base : NULL;
}
