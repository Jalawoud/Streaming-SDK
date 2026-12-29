#pragma once
#include "media.h"

// The isolated audio ABI carries interleaved PCM, bounded data views and
// scalar timing. SDL callback addresses, userdata, and device IDs stay local.
namespace external::audio {
enum Operation : uint32_t { Period = 10, Submit, Render, Clock, Data };
enum Callback : uint64_t { Samples = 1, Position = 2, View = 4, Metrics = 8 };

inline bool format(uint32_t channels, uint32_t rate) {
  return channels >= 1 && channels <= 8 &&
         (rate == 8000 || rate == 12000 || rate == 16000 || rate == 24000 || rate == 48000);
}

// Keep the callback cadence and queue bounded independently of the provider.
inline bool period(uint32_t frames, uint32_t rate) {
  return frames >= rate / 400 && frames <= rate / 10;
}
} // namespace external::audio
