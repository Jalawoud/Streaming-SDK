#pragma once

#include "media.h"

// Private operations and plain values, shared only by the input bridge and
// the worker. A callback bit advertises availability, never a function pointer.
namespace external::input {
enum Op : uint32_t {
  PadMap = 48, PadEffect, Surface, Attributes, Payload,
  Desktop = 10, Map, Controllers, Battery, Attached, BatteryAt, Details, Rumble,
  Block, Arrival, Decoded, Presentation, Clock, Gap, Counters, Poll,
  Connected, Message, Prepare, Result,
};
constexpr uint64_t bit(Op op) { return uint64_t{1} << op; }
// Optional legacy callback is invoked as part of Controllers, not a new RPC.
constexpr uint64_t telemetry_callback = UINT64_C(1) << 53;
constexpr uint64_t pad_v2 = bit(Attached) | bit(BatteryAt) | bit(Details) | bit(Rumble) |
                            bit(Surface) | bit(Attributes) | bit(Payload);
constexpr uint64_t samples = bit(Block) | bit(Arrival) | bit(Decoded) | bit(Presentation) |
                             bit(Clock) | bit(Gap) | bit(Counters) | bit(Poll) |
                             bit(Connected) | bit(Message) | bit(Prepare) | bit(Result);
// Match the connected route envelope. Results also include response metadata.
constexpr uint32_t proposal_limit = 2200000;
constexpr size_t context_limit = 4u << 20;
static_assert(sizeof(StreamingProposalV1) == 12);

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
static_assert(sizeof(StreamingPadSnapshotV1) == 100 && sizeof(StreamingPadV1) == 16);
}  // namespace external::input
