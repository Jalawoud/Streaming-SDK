#pragma once
#include "playout_rpc.h"

extern "C" {
uint64_t streaming_vrr_deadline_v1(const StreamingWholeTiming *, unsigned, uint64_t, uint64_t, uint64_t, unsigned, unsigned);
uint64_t streaming_vrr_playout_v1(StreamingPlayout *, const StreamingWholeTiming *, uint64_t);
uint64_t streaming_vrr_playout_v2(StreamingFifoClock *, const StreamingWholeTiming *, uint64_t, uint64_t);
uint64_t streaming_vrr_playout_v3(StreamingFifoClock *, StreamingFifoBuffer *, const StreamingWholeTiming *,
                           uint64_t, uint64_t, uint64_t, unsigned, unsigned);
uint64_t streaming_vrr_playout_v4(StreamingAdaptiveFifo *, const StreamingWholeTiming *, uint64_t, uint64_t, unsigned, unsigned);
uint64_t streaming_vrr_playout_v5(StreamingAdaptiveFifo *, StreamingFifoControl *, const StreamingWholeTiming *, const StreamingFifoWindow *, uint64_t);
uint64_t streaming_vrr_playout_v6(StreamingAdaptiveFifo *, StreamingFifoControl *, const StreamingWholeTiming *, const StreamingFifoWindow *, uint64_t, uint64_t);
uint64_t streaming_vrr_playout_v6_smooth(StreamingAdaptiveFifo *, StreamingFifoControl *, const StreamingWholeTiming *, const StreamingFifoWindow *, uint64_t, uint64_t);
}

struct PlayoutApi {
  decltype(&streaming_vrr_deadline_v1) deadline = streaming_vrr_deadline_v1;
  decltype(&streaming_vrr_playout_v1) cursor = streaming_vrr_playout_v1;
  decltype(&streaming_vrr_playout_v2) fifo = streaming_vrr_playout_v2;
  decltype(&streaming_vrr_playout_v3) buffered = streaming_vrr_playout_v3;
  decltype(&streaming_vrr_playout_v4) adaptive = streaming_vrr_playout_v4;
  decltype(&streaming_vrr_playout_v5) predictive = streaming_vrr_playout_v5;
  decltype(&streaming_vrr_playout_v6) at_age = streaming_vrr_playout_v6;
  decltype(&streaming_vrr_playout_v6_smooth) smooth = streaming_vrr_playout_v6_smooth;

  bool complete() const {
    return deadline && cursor && fifo && buffered && adaptive && predictive && at_age && smooth;
  }
};

static bool dispatch_playout(const PlayoutApi &api, const PlayoutRequest &q, PlayoutReply &r) {
  if (!api.complete()) return false;
  const auto *s = &q.timing;
  const auto *w = &q.window;
  auto fifo = q.fifo;
  auto buffer = q.buffer;
  auto clock = q.adaptive;
  auto control = q.control;
  r = {};
  switch (q.op) {
    case PlayoutOp::Deadline:
      if (!w->refresh || q.kind > STREAMING_SLOT_RELEASE) return false;
      r.due = api.deadline(s, q.kind, q.target, q.now, q.motion, w->refresh, w->tolerance);
      return true;
    case PlayoutOp::Cursor:
      r.due = api.cursor(&fifo.cursor, s, q.now);
      break;
    case PlayoutOp::Fifo:
      r.due = api.fifo(&fifo, s, q.now, q.hold);
      break;
    case PlayoutOp::Buffered:
      r.due = api.buffered(&fifo, &buffer, s, q.now, q.hold, q.extra, w->refresh, w->tolerance);
      r.reset = buffer.epoch != q.buffer.epoch || buffer.block != q.buffer.block ||
                buffer.peak != q.buffer.peak || buffer.second != q.buffer.second ||
                buffer.previous != q.buffer.previous;
      r.offset = buffer.offset;
      break;
    case PlayoutOp::Adaptive:
      r.due = api.adaptive(&clock, s, q.now, w->limit, w->refresh, w->tolerance);
      break;
    case PlayoutOp::Predictive:
      r.due = api.predictive(&clock, &control, s, w, q.now);
      break;
    case PlayoutOp::AtAge:
      r.due = api.at_age(&clock, &control, s, w, q.now, q.age);
      break;
    case PlayoutOp::Smooth:
      r.due = api.smooth(&clock, &control, s, w, q.now, q.age);
      break;
    default:
      return false;
  }
  if (q.op <= PlayoutOp::Buffered) {
    r.base = fifo.cursor.deadline;
    r.remainder = fifo.cursor.remainder;
    r.room = fifo.room;
    r.recover = fifo.recover;
    r.ticks = fifo.ticks;
  } else {
    r.reset = clock.samples != q.adaptive.samples || clock.count != q.adaptive.count ||
              clock.peak != q.adaptive.peak || clock.previous != q.adaptive.previous ||
              control.flip != q.control.flip || control.interval != q.control.interval ||
              control.completed != q.control.completed || control.service != q.control.service ||
              control.lead != q.control.lead || control.pressure != q.control.pressure;
    r.interval = clock.interval;
    r.age = clock.age;
    r.arrival = control.arrival;
    r.rate = control.rate;
    r.scan = control.scan;
    r.early = control.early;
    r.peak = control.peak;
    r.count = control.count;
  }
  return true;
}
