#pragma once
#include "playout_rpc.h"
#include <cstring>

namespace playout_host {

// Do not copy ABI padding from the presenter's stack into the pipe.
static void init(PlayoutRequest &q, PlayoutOp op, const StreamingWholeTiming &s, uint64_t now) {
  std::memset(&q, 0, sizeof(q));
  q.op = op;
  q.now = now;
  q.timing.sent = s.sent;
  q.timing.next = s.next;
  q.timing.handoff = s.handoff;
  q.timing.receive = s.receive;
  q.timing.assembled = s.assembled;
  q.timing.reserve = s.reserve;
  q.timing.period = s.period;
  q.timing.clock.delay = s.clock.delay;
  q.timing.clock.previous = s.clock.previous;
  q.timing.clock.phase = s.clock.phase;
  q.timing.clock.samples = s.clock.samples;
  q.timing.clock.refresh = s.clock.refresh;
  q.timing.clock.constrained = s.clock.constrained;
}

static uint64_t deadline(const StreamingWholeTiming *s, unsigned kind, uint64_t target, uint64_t now,
                         uint64_t motion, unsigned refresh, unsigned tolerance) {
  PlayoutRequest q;
  init(q, PlayoutOp::Deadline, *s, now);
  q.kind = kind;
  q.target = target;
  q.motion = motion;
  q.window.refresh = refresh;
  q.window.tolerance = tolerance;
  PlayoutReply r{};
  if (!proxy_playout(q, r)) return target;
  if (kind == STREAMING_SLOT_PREVIEW)
    return s->handoff && motion >= refresh && r.due >= s->handoff &&
           r.due - s->handoff == motion ? r.due : 0;
  if (kind == STREAMING_SLOT_RELEASE)
    return streaming_interval_error(r.due, target) <= 5ULL * tolerance ? r.due : target;
  // A late original may still have a nominal slot before first-packet
  // receipt. Preserve that slot without permitting a longer future wait.
  if (kind != STREAMING_SLOT_REAL || !s->receive || now < s->receive ||
      now - s->receive >= STREAMING_REPAIR_AGE_US ||
      (r.due < s->receive ? s->receive - r.due > STREAMING_VRR_FEEDBACK_STALE_US :
                            r.due - s->receive > STREAMING_REPAIR_AGE_US)) return target;
  return r.due;
}

// An expired packet may still move the FIFO cursor, with no wait requested.
// The optional display reserve is independent of the original's packet age.
static uint64_t fifo_step(PlayoutRequest &q, StreamingPlayout *cursor, StreamingFifoClock *fifo = nullptr,
                          StreamingFifoBuffer *buffer = nullptr) {
  q.fifo.cursor.source = cursor->source;
  q.fifo.cursor.deadline = cursor->deadline;
  q.fifo.cursor.remainder = cursor->remainder;
  if (fifo) {
    q.fifo.room = fifo->room;
    q.fifo.recover = fifo->recover;
    q.fifo.ticks = fifo->ticks;
  }
  if (buffer) q.buffer = *buffer;
  PlayoutReply r{};
  const auto &s = q.timing;
  const uint64_t slack = fifo ? uint64_t(STREAMING_REPAIR_AGE_US) : s.reserve;
  if (!proxy_playout(q, r) || !r.base || !s.next.valid || !s.receive ||
      s.assembled < s.receive || s.assembled > q.now || r.remainder >= 9 ||
      (r.base < s.receive ? s.receive - r.base > slack : r.base - s.receive > STREAMING_REPAIR_AGE_US) ||
      r.offset > q.extra || r.offset > 10000 || r.reset > 1 ||
      r.recover > 2 * STREAMING_REPAIR_AGE_US || r.room > 2 * STREAMING_REPAIR_AGE_US || r.ticks >= 90000 ||
      (r.due && (r.due < r.base || r.due - r.base != r.offset ||
                 q.now - s.receive >= STREAMING_REPAIR_AGE_US + r.offset))) {
    if (fifo) *fifo = {};
    else *cursor = {};
    if (buffer) *buffer = {};
    return 0;
  }
  cursor->source = s.next;
  cursor->deadline = r.base;
  cursor->remainder = r.remainder;
  if (fifo) {
    fifo->room = r.room;
    fifo->recover = r.recover;
    fifo->ticks = r.ticks;
  }
  if (buffer) {
    if (r.reset) {
      *buffer = {};
      buffer->epoch = r.base;
    }
    buffer->offset = r.offset;
  }
  return r.due;
}

static uint64_t cursor(StreamingPlayout *c, const StreamingWholeTiming *s, uint64_t now) {
  PlayoutRequest q;
  init(q, PlayoutOp::Cursor, *s, now);
  return fifo_step(q, c);
}

static uint64_t fifo(StreamingFifoClock *c, const StreamingWholeTiming *s, uint64_t now, uint64_t hold) {
  PlayoutRequest q;
  init(q, PlayoutOp::Fifo, *s, now);
  q.hold = hold;
  return fifo_step(q, &c->cursor, c);
}

static uint64_t buffered(StreamingFifoClock *c, StreamingFifoBuffer *b, const StreamingWholeTiming *s, uint64_t now,
                         uint64_t hold, uint64_t extra, unsigned refresh, unsigned tolerance) {
  PlayoutRequest q;
  init(q, PlayoutOp::Buffered, *s, now);
  q.hold = hold;
  q.extra = extra;
  q.window.refresh = refresh;
  q.window.tolerance = tolerance;
  return fifo_step(q, &c->cursor, c, b);
}

static uint64_t adaptive_step(PlayoutOp op, StreamingAdaptiveFifo *c, StreamingFifoControl *p,
                              const StreamingWholeTiming *s, const StreamingFifoWindow *w,
                              uint64_t now, uint64_t age) {
  PlayoutRequest q;
  init(q, op, *s, now);
  q.adaptive = *c;
  if (p) q.control = *p;
  q.window.slot = w->slot;
  q.window.limit = w->limit;
  q.window.header = w->header;
  q.window.refresh = w->refresh;
  q.window.tolerance = w->tolerance;
  q.window.goal = w->goal;
  q.window.base_limit = w->base_limit;
  q.age = age;
  PlayoutReply r{};
  const uint64_t max_limit = p ? uint64_t(STREAMING_FIFO_MAX_AGE_US) : STREAMING_VRR_QUEUE_HORIZON_US;
  if (!proxy_playout(q, r) || !r.due || !s->next.valid || !s->receive ||
      s->assembled < s->receive || s->assembled > now || r.due < now ||
      w->limit > max_limit || r.due - s->receive > w->limit ||
      r.age > w->limit || r.reset > 1 || r.interval > STREAMING_VRR_FEEDBACK_STALE_US ||
      (p && (r.scan < r.due || r.scan - r.due > STREAMING_VRR_FEEDBACK_STALE_US ||
             r.count >= STREAMING_ADAPTIVE_BLOCK || r.rate > STREAMING_VRR_FEEDBACK_STALE_US ||
             streaming_interval_error(r.arrival, s->receive) > 2ULL * w->refresh ||
             r.early > 2ULL * w->refresh || r.peak > 2ULL * w->refresh))) {
    *c = {};
    if (p) *p = {};
    return 0;
  }
  if (r.reset) {
    *c = {};
    if (p) *p = {};
  }
  c->source = s->next;
  c->deadline = r.due;
  c->age = r.age;
  c->interval = r.interval;
  if (p) {
    p->projections = 0;
    p->arrival = r.arrival;
    p->rate = r.rate;
    p->scan = r.scan;
    p->early = r.early;
    p->peak = r.peak;
    p->count = r.count;
  }
  return r.due;
}

static uint64_t adaptive(StreamingAdaptiveFifo *c, const StreamingWholeTiming *s, uint64_t now, uint64_t limit,
                         unsigned refresh, unsigned tolerance) {
  StreamingFifoWindow w{};
  w.limit = limit;
  w.refresh = refresh;
  w.tolerance = tolerance;
  return adaptive_step(PlayoutOp::Adaptive, c, nullptr, s, &w, now, 0);
}

static uint64_t predictive(StreamingAdaptiveFifo *c, StreamingFifoControl *p, const StreamingWholeTiming *s,
                           const StreamingFifoWindow *w, uint64_t now) {
  return adaptive_step(PlayoutOp::Predictive, c, p, s, w, now, 0);
}

template <PlayoutOp Op>
static uint64_t at_age(StreamingAdaptiveFifo *c, StreamingFifoControl *p, const StreamingWholeTiming *s,
                       const StreamingFifoWindow *w, uint64_t now, uint64_t age) {
  return adaptive_step(Op, c, p, s, w, now, age);
}

} // namespace playout_host

static void *playout_symbol(const char *name) {
  using namespace playout_host;
  if (!std::strcmp(name, "streaming_vrr_deadline_v1")) return reinterpret_cast<void *>(deadline);
  if (!std::strcmp(name, "streaming_vrr_playout_v1")) return reinterpret_cast<void *>(cursor);
  if (!std::strcmp(name, "streaming_vrr_playout_v2")) return reinterpret_cast<void *>(fifo);
  if (!std::strcmp(name, "streaming_vrr_playout_v3")) return reinterpret_cast<void *>(buffered);
  if (!std::strcmp(name, "streaming_vrr_playout_v4")) return reinterpret_cast<void *>(adaptive);
  if (!std::strcmp(name, "streaming_vrr_playout_v5")) return reinterpret_cast<void *>(predictive);
  if (!std::strcmp(name, "streaming_vrr_playout_v6")) return reinterpret_cast<void *>(at_age<PlayoutOp::AtAge>);
  if (!std::strcmp(name, "streaming_vrr_playout_v6_smooth")) return reinterpret_cast<void *>(at_age<PlayoutOp::Smooth>);
  return nullptr;
}
