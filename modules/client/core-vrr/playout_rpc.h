#pragma once
// The shared C ABI uses C99 compound literals and integer enum constants.
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wmissing-field-initializers"
#if defined(__clang__)
#pragma GCC diagnostic ignored "-Wmissing-braces"
#pragma GCC diagnostic ignored "-Wsign-compare"
#elif defined(__GNUC__)
#pragma GCC diagnostic ignored "-Wextra"
#endif
#include "../predictive_fifo.h"
#pragma GCC diagnostic pop
#include <type_traits>

// The application owns each clock. A preview or a trial can use a copy
// without advancing the actual presentation timeline in the worker.
enum class PlayoutOp : uint32_t { Deadline, Cursor, Fifo, Buffered, Adaptive, Predictive, AtAge, Smooth };

struct PlayoutRequest {
  PlayoutOp op;
  uint32_t kind;
  uint64_t now, target, motion, hold, extra, age;
  StreamingWholeTiming timing;
  StreamingFifoWindow window;
  StreamingFifoClock fifo;
  StreamingFifoBuffer buffer;
  StreamingAdaptiveFifo adaptive;
  StreamingFifoControl control;
};

// Only send the parts of the clock that the planner can advance. Observed
// display and GPU samples can be reset on a discontinuity, never fabricated.
struct PlayoutReply {
  uint64_t due, base, room, recover, offset;
  uint32_t remainder, ticks, reset, count;
  uint64_t interval, age, arrival, rate, scan, early, peak;
};

static_assert(std::is_trivially_copyable_v<PlayoutRequest> && sizeof(PlayoutRequest) == 480);
static_assert(std::is_trivially_copyable_v<PlayoutReply> && sizeof(PlayoutReply) == 112);
