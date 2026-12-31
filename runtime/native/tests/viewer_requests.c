// Test-only session hook. Stage synthetic JSON through connected(), never
// through shared static memory. The next correlation tag folds every byte
// consumed by the previous result callback, including the approval outcome.
#include "session_hooks.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint8_t request[2048];
    uint32_t length, receipt;
} Peer;

static void *open_peer(const StreamingOpenV1 *info) {
    (void)info;
    return calloc(1, sizeof(Peer));
}

static void connected(void *ctx, const uint8_t *p, size_t n) {
    Peer *s = ctx;
    s->length = 0;
    if (p && n && n <= sizeof(s->request)) {
        memcpy(s->request, p, n);
        s->length = (uint32_t)n;
    }
}

static int32_t next_request(void *ctx, uint64_t now, StreamingProposalV1 *request,
                            uint8_t *out, uint32_t capacity) {
    (void)now;
    Peer *s = ctx;
    if (!s->length || s->length > capacity) return STREAMING_HOOK_IDLE;
    memcpy(out, s->request, s->length);
    *request = (StreamingProposalV1){.tag=s->receipt,.length=s->length};
    s->length = 0;
    return STREAMING_HOOK_VIEWER;
}

static void result(void *ctx, uint32_t tag, int32_t accepted, const uint8_t *bytes, size_t count) {
    Peer *s = ctx;
    if (s->receipt != tag || (count && !bytes)) {
        s->receipt = UINT32_MAX;
        return;
    }
    s->receipt = tag * 33u + (accepted ? 1u : 2u);
    for (size_t i = 0; i < count; ++i) s->receipt = s->receipt * 33u + bytes[i];
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingSessionHooksV1 hook = {
        .base = {.version=1, .size=sizeof(hook), .id=PEER_ID,
                 .contract="session-hooks/1", .open=open_peer, .close=free},
        .connected=connected, .poll=next_request, .result=result
    };
    return !strcmp(contract, hook.base.contract) ? &hook.base : NULL;
}
