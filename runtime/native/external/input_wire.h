#pragma once

#include "media.h"

// Private operations and plain values, shared only by the input bridge and
// the worker. A callback bit advertises availability, never a function pointer.
namespace external::input {
enum Op : uint32_t {
  Desktop = 10, Map, Controllers, Battery, Attached, BatteryAt, Details, Rumble,
  Block, Arrival, Decoded, Presentation, Clock, Gap, Counters, Poll,
};
constexpr uint64_t bit(Op op) { return uint64_t{1} << op; }
constexpr uint64_t pad_v2 = bit(Attached) | bit(BatteryAt) | bit(Details) | bit(Rumble);
constexpr uint64_t samples = bit(Block) | bit(Arrival) | bit(Decoded) | bit(Presentation) |
                             bit(Clock) | bit(Gap) | bit(Counters) | bit(Poll);

// Collect the optional tails on the same poll. Host-side reads then require
// neither an extra round trip per connected gamepad nor another device scan.
constexpr uint32_t pad_limit = 16;
struct PadPoll {
  uint32_t count;
  StreamingControllerV1 pads[pad_limit];
  uint8_t attached[pad_limit];
  int8_t battery[pad_limit];
  uint8_t state[pad_limit], percent[pad_limit];
  int32_t has_details;
  StreamingPadDetailsV2 details;
};

// All host-to-worker ABI records below contain only initialized scalar
// fields. A change introducing padding or pointers needs a new wire format.
static_assert(sizeof(StreamingDesktopEventV1) == 48 && sizeof(StreamingFocusedEventV1) == 96);
static_assert(sizeof(StreamingBlockV1) == 32 && sizeof(StreamingArrivalV1) == 40 &&
              sizeof(StreamingDecodedV1) == 24 && sizeof(StreamingPresentationV1) == 48 &&
              sizeof(StreamingAudioClockV1) == 24 && sizeof(StreamingCountersV1) == 38 * 8);
static_assert(sizeof(StreamingFeedbackV1) == 976);
}  // namespace external::input
