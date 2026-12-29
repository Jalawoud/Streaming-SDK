// Linux compatibility fixture. In addition to the public pacing table the
// Wayland tracker can borrow these optional whole-picture playout exports.
#include "pacing_callbacks.c"
#include "playout_types.h"

uint64_t streaming_vrr_deadline_v1(const StreamingWholeTiming *s, unsigned kind, uint64_t target,
                                   uint64_t now, uint64_t motion, unsigned refresh, unsigned tolerance) {
    if (refresh != 8333 || tolerance != 500 || s->period != 16667 || target != now) return 0;
    return kind == STREAMING_SLOT_PREVIEW ? s->handoff + motion : target + motion;
}
uint64_t streaming_vrr_playout_v1(StreamingPlayout *c, const StreamingWholeTiming *s, uint64_t now) {
    if (c->source.seq + 1 != s->next.seq || now - s->receive != 1000 || s->reserve != 3800) return 0;
    c->source = s->next;
    c->remainder = (c->remainder + 1) % 9;
    return c->deadline = now + 101;
}
uint64_t streaming_vrr_playout_v2(StreamingFifoClock *c, const StreamingWholeTiming *s,
                                  uint64_t now, uint64_t hold) {
    if (!streaming_vrr_playout_v1(&c->cursor, s, now)) return 0;
    c->room = hold;
    c->ticks += 1500;
    return c->cursor.deadline += 1;
}
uint64_t streaming_vrr_playout_v3(StreamingFifoClock *c, StreamingFifoBuffer *buffer,
                                  const StreamingWholeTiming *s, uint64_t now, uint64_t hold,
                                  uint64_t extra, unsigned refresh, unsigned tolerance) {
    if (refresh != 8333 || tolerance != 500 || !streaming_vrr_playout_v2(c, s, now, hold)) return 0;
    buffer->offset = extra / 7;
    return c->cursor.deadline + buffer->offset;
}
uint64_t streaming_vrr_playout_v4(StreamingAdaptiveFifo *c, const StreamingWholeTiming *s, uint64_t now,
                                  uint64_t limit, unsigned refresh, unsigned tolerance) {
    if (limit != 39000 || refresh != 8333 || tolerance != 500 || s->next.seq != c->source.seq + 1)
        return 0;
    c->source = s->next;
    c->interval = s->period;
    c->age = now - s->receive + 104;
    return c->deadline = now + 104;
}
static uint64_t forecast(StreamingAdaptiveFifo *c, StreamingFifoControl *p, const StreamingWholeTiming *s,
                         const StreamingFifoWindow *w, uint64_t now, uint64_t age) {
    if (!streaming_vrr_playout_v4(c, s, now, w->limit, w->refresh, w->tolerance) ||
        w->header != 200 || w->goal != 9950 || w->base_limit != w->limit) return 0;
    c->age = age;
    c->deadline = s->receive + age;
    p->arrival = s->receive;
    p->scan = c->deadline + w->header;
    p->count++;
    return c->deadline;
}
uint64_t streaming_vrr_playout_v5(StreamingAdaptiveFifo *c, StreamingFifoControl *p,
                                  const StreamingWholeTiming *s, const StreamingFifoWindow *w, uint64_t now) {
    return forecast(c, p, s, w, now, 1105);
}
uint64_t streaming_vrr_playout_v6(StreamingAdaptiveFifo *c, StreamingFifoControl *p,
                                  const StreamingWholeTiming *s, const StreamingFifoWindow *w,
                                  uint64_t now, uint64_t age) {
    return forecast(c, p, s, w, now, age);
}
uint64_t streaming_vrr_playout_v6_smooth(StreamingAdaptiveFifo *c, StreamingFifoControl *p,
                                         const StreamingWholeTiming *s, const StreamingFifoWindow *w,
                                         uint64_t now, uint64_t age) {
    return forecast(c, p, s, w, now, age + 7);
}
