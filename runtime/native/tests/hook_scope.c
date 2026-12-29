// One public session hook built for each independent data declaration.
// The only output is a negotiated message after all checks succeed.
#include "session_hooks.h"
#include <string.h>
#ifdef FIRST
#define OWN 6000
#define OTHER 6001
#define NAME "first"
#define VALUE "firstSample"
#define SIBLING "secondSample"
#define DENY "read-b"
#else
#define OWN 6001
#define OTHER 6000
#define NAME "second"
#define VALUE "secondSample"
#define SIBLING "firstSample"
#define DENY "read-a"
#endif
static struct Hook { unsigned step, seen, bad; } state;
static void *start(const StreamingOpenV1 *v) {
    memset(&state, 0, sizeof(state));
    return v && !v->window ? &state : NULL;
}
static void close_hook(void *p) { (void)p; }
static int contains(const uint8_t *bytes, size_t n, const char *word) {
    size_t size = strlen(word);
    if (size > n) return 0;
    for (size_t i = 0; i <= n - size; ++i)
        if (!memcmp(bytes + i, word, size)) return 1;
    return 0;
}
static void connected(void *p, const uint8_t *data, size_t n) {
    struct Hook *h = p;
    if (contains(data, n, VALUE) && !contains(data, n, SIBLING) &&
        !contains(data, n, "unselected") && contains(data, n, "\"app\":42") &&
        contains(data, n, OWN == 6000 ? "\"messages\":[6000]" : "\"messages\":[6001]"))
        h->seen |= 1;
}
static void message(void *p, uint32_t id, const uint8_t *bytes, size_t n) {
    struct Hook *h = p;
    if (id == OWN && n == 1 && *bytes == OWN - 5990) h->seen |= 2;
    else h->bad = 1;
}
static void arrival(void *p, const StreamingArrivalV1 *v, const uint8_t *data) {
    struct Hook *h = p;
    if (v->frame == 12 && v->bytes == 2 &&
        (OWN == 6000 ? data && !memcmp(data, "ab", 2) : !data)) h->seen |= 4;
    else h->bad = 1;
}
static int32_t poll(void *p, uint64_t now, StreamingProposalV1 *v, uint8_t *data, uint32_t capacity) {
    struct Hook *h = p;
    if (!now || capacity < 64 || h->bad || h->step >= 4) return STREAMING_HOOK_IDLE;
    unsigned step = h->step;
    if (step == 0 || (step == 2 && OWN == 6000)) {
        const char *request = step == 0 ? "{\"operation\":\"" DENY "\"}" : "{\"operation\":\"read-a\"}";
        v->length = (uint32_t)strlen(request);
        v->tag = step + 1;
        memcpy(data, request, v->length);
        return STREAMING_HOOK_REQUEST;
    }
    if (step > 1 && h->seen != 7) return STREAMING_HOOK_IDLE;
    *v = (StreamingProposalV1){step + 1, step == 1 ? OTHER : OWN, 2};
    data[0] = OWN - 5990;
    data[1] = (uint8_t)step;
    if (step > 1) h->step = 4;
    return STREAMING_HOOK_MESSAGE;
}
static void result(void *p, uint32_t tag, int32_t accepted, const uint8_t *bytes, size_t n) {
    struct Hook *h = p;
    if (h->step >= 4) return;
    if (tag != h->step + 1) { h->bad = 1; return; }
    if (tag <= 2 ? (!accepted && !n) : (accepted && contains(bytes, n, "70617373")))
        ++h->step;
    else h->bad = 1;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingSessionHooksV1 table = {
        .base={.version=1, .size=sizeof(table), .contract="session-hooks/1",
            .id="core.session-hooks." NAME, .open=start, .close=close_hook},
        .connected=connected, .message=message, .arrival=arrival, .poll=poll, .result=result
    };
    return !strcmp(table.base.contract, contract) ? &table.base : NULL;
}
