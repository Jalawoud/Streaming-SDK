#ifndef STREAMING_PYRO_FRAMING_H
#define STREAMING_PYRO_FRAMING_H

#include "packets.h"
#include <pyrowaveframing.h>

inline bool streaming_parse_pyro_frame(const uint8_t *data, size_t size,
                               const StreamingPyroPacket *packets, size_t count,
                               uint32_t critical,
                               const PyroWaveFraming::StreamGeometry &geometry,
                               std::vector<PyroWaveFraming::Segment> &segments,
                               PyroWaveFraming::Frame &frame, std::string &error) {
  segments.clear();
  if (count > STREAMING_PYRO_MAX_PACKETS || (count && !packets) || critical > count) {
    error = "invalid PyroWave packet count or critical prefix";
    return false;
  }
  segments.reserve(count);
  size_t offset = 0;
  for (size_t i = 0; i < count; ++i) {
    const auto &packet = packets[i];
    if (!packet.size || packet.size > size - offset ||
        (packet.flags != 0 && packet.flags != STREAMING_PYRO_LOST &&
         packet.flags != STREAMING_PYRO_RECORD_START)) {
      error = "invalid PyroWave packet map entry";
      return false;
    }
    segments.push_back({offset, packet.size, packet.flags == STREAMING_PYRO_LOST,
                        packet.flags == STREAMING_PYRO_RECORD_START});
    offset += packet.size;
  }
  return PyroWaveFraming::parse(data, size, segments, critical, geometry, frame,
                               error, false);
}

#endif
