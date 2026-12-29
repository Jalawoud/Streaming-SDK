#pragma once
#include "data_wire.h"
#include "stream_provider.h"
#include "stream_compat.h"

namespace external::stream {
enum Operation : uint32_t { Command = 10, Negotiate, Start, Pump, Event, Stop,
                            ConnectedCommand, ConnectedNegotiate };
enum Service : uint32_t { Now, Stopped, Video, Submit, Feedback, Discontinuity, Clock, Frame,
                          PeerRead, PeerWrite };
constexpr size_t max_request = 1u << 20;
constexpr size_t max_response = 8u << 20;
constexpr size_t max_description = 65536;
constexpr size_t max_packets = 4096;
constexpr size_t max_frame = max_packets * 1024;
static_assert(sizeof(VsPacket) == 8 && sizeof(StreamingAudioClockV1) == 24 &&
              sizeof(StreamingLocalFeedbackV1) == 6);
inline bool handles(const std::string &role) {
  return role == "host-provider/1" || role == "session-provider/1";
}
bool table(StreamingMediaV1 *api, uint64_t callbacks);
uint64_t callbacks(const StreamingMediaV1 *api);
bool run(Worker &w, uint32_t instance, uint32_t op, Reader &in, Bytes &out);
} // namespace external::stream
