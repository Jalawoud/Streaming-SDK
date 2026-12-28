/* A real packaged session-hook provider. Poll returns the observed events
 * as a small binary message so callers can verify delivery and isolation. */
#include "session_hooks.h"
#include <string.h>

#ifdef LEGACY
#define NAME "legacy"
#else
#define NAME "current"
#endif

static _Thread_local uint8_t events[16];
static void *begin(const StreamingOpenV1 *v) {
    if (!v || v->width != 640) return NULL;
    memset(events, 0, sizeof events);
    return events;
}
static void end(void *p) { (void)p; }
static void mark(void *p, unsigned i, int good) {
    if (p == events && good) events[i]++;
}
static void connected(void *p, const uint8_t *data, size_t len) {
    mark(p, 0, len == 9 && !memcmp(data, "{\"n\": 12}", 9));
}
static void block(void *p, const StreamingBlockV1 *b) {
    mark(p, 1, b->frame == 7 && b->index == 1 && b->blocks == 3 &&
        b->data == 6 && b->parity == 2 && b->received_data == 5 &&
        b->received_parity == 1 && b->outcome == STREAMING_BLOCK_RECOVERED);
}
static void arrival(void *p, const StreamingArrivalV1 *a, const uint8_t *data) {
    mark(p, data ? 3 : 2, a->frame == 7 && a->rtp == 9 && a->bytes == 3 &&
        a->idr && a->rtt_ms == 21 && a->variance_ms == 2 &&
        a->first_us == 180 && a->assembled_us == 200 &&
        (!data || !memcmp(data, "\0\n\xff", 3)));
}
static void decoded(void *p, const StreamingDecodedV1 *d) {
    mark(p, 4, d->frame == 7 && d->rtp == 9 && d->submitted_us == 222 && d->output_us == 254);
}
static void presentation(void *p, const StreamingPresentationV1 *s) {
    mark(p, 5, (s->kind == STREAMING_SUBMISSION && s->id == 33 && s->accepted && s->frame == 7) ||
        (s->kind == STREAMING_PRESENT_CALL && s->time_us == 378));
}
static void clock_sample(void *p, const StreamingAudioClockV1 *c) {
    mark(p, 6, c->position == (1ull << 61) && c->time_us == 23 &&
        c->rate == 48000 && c->discontinuity == 7);
}
static void message(void *p, uint32_t id, const uint8_t *data, size_t n) {
    mark(p, 7, id == 72 && n == 3 && !memcmp(data, "\0\n\xff", 3));
}
static void gap(void *p, uint64_t n) { mark(p, 8, n == (1ull << 62)); }
static int32_t prepare(void *p, const uint8_t *data, size_t n) {
    mark(p, 9, n == 2 && !memcmp(data, "{}", 2));
    return n == 2 ? 1 : (n == 3 ? 0 : -7);
}
static void counters(void *p, const StreamingCountersV1 *c) {
    mark(p, 10, c->outcomes[2].blocks == 1 && c->outcomes[2].received_data == 5 &&
        c->frames_complete == 17 && c->wire_bytes == (1ull << 61) && c->decode_errors == 0);
}
static void result(void *p, uint32_t tag, int32_t ok, const uint8_t *data, size_t n) {
    if (tag == 22) mark(p, 11, ok && n == 2 && !memcmp(data, "{}", 2));
    if (tag == 23) mark(p, 12, !ok && !n);
    if (tag == 24) mark(p, 13, !ok && !n);
}
static int32_t poll(void *p, uint64_t now, StreamingProposalV1 *out, uint8_t *dst, uint32_t cap) {
    const char route[] = "{\"operation\":\"read\"}";
    if (p != events || now == 0) return STREAMING_HOOK_IDLE;
    if (now == 1 && cap >= sizeof events) {
        *out = (StreamingProposalV1){21, 65537, sizeof events};
        memcpy(dst, events, sizeof events);
        return STREAMING_HOOK_MESSAGE;
    }
    if (now == 2 && cap >= sizeof route - 1) {
        *out = (StreamingProposalV1){22, 0, sizeof route - 1};
        memcpy(dst, route, sizeof route - 1);
        return STREAMING_HOOK_REQUEST;
    }
    if (now == 3) {
        *out = (StreamingProposalV1){23, 11, 0};
        return STREAMING_HOOK_MESSAGE;
    }
    *out = (StreamingProposalV1){24, 11, cap};
    if (now == 4) out->length = cap + 1;
    if (now == 5) return 7;
    if (now == 6) return STREAMING_HOOK_REQUEST;
    return STREAMING_HOOK_MESSAGE;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingSessionHooksExV1 provider = {
        .hooks = {
            .base = {
                .version = STREAMING_MEDIA_ABI,
#ifdef LEGACY
                .size = sizeof(StreamingSessionHooksV1),
#else
                .size = sizeof(StreamingSessionHooksExV1), .capabilities = STREAMING_EXTENDED_FACTS,
#endif
                .id = "core.session-hooks." NAME, .contract = "session-hooks/1",
                .open = begin, .close = end
            },
            .connected = connected, .block = block, .arrival = arrival, .decoded = decoded,
            .presentation = presentation, .clock = clock_sample, .message = message,
            .poll = poll, .result = result, .gap = gap
        },
        .prepare = prepare, .counters = counters
    };
    return &provider.hooks.base;
}
