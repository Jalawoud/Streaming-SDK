#pragma once
// The old Tsuki v2 statistics export points into the provider's own
// storage. Resolve it and read the completed entry only inside its worker.
// Never forward the pointer, the clock function, or the rest of the ring.
#include "../pacing_provider.h"

namespace legacy_timing {
struct Sample {
  uint64_t id, submitted;
  uint32_t rtp, drawing, flags, lateness, buffer;
  int32_t correction;
  uint32_t jerk;
  int32_t wait, trim, error;
  uint32_t lead;
};
struct Stats {
  uint32_t size, open, active, vsync, vrr, count;
  Sample ring[64];
  uint32_t reserved[2];
  uint64_t text;
  StreamingCaptureClockReader clock;
  uint32_t unused, possible;
  uint32_t queue[64]; // optional suffix
};
using Read = const Stats *(*)();

inline StreamingPacingDetailV1 detail(const Stats *s, uint64_t id, uint64_t submitted) {
  if (!s || s->size < offsetof(Stats, queue) || s->open != 1 || !s->count ||
      s->active > 1 || s->vsync > 1 || s->vrr > 1 || s->possible > 1) return {};
  const auto index = (s->count - 1) % 64;
  const Sample &f = s->ring[index];
  if (f.id != id || f.submitted != submitted || !submitted || (f.flags & ~31u)) return {};
  StreamingPacingDetailV1 out{};
  out.id = f.id;
  out.submitted_us = f.submitted;
  out.rtp = f.rtp;
  out.flags = (f.flags << 4) | (s->active * STREAMING_DETAIL_ACTIVE) |
    (s->vsync * STREAMING_DETAIL_VSYNC) | (s->vrr * STREAMING_DETAIL_VRR) |
    (s->possible * STREAMING_DETAIL_POSSIBLE);
  if (s->size >= sizeof(Stats)) {
    out.flags |= STREAMING_DETAIL_QUEUE;
    out.queue_us = s->queue[index];
  }
  out.drawing_us = f.drawing;
  out.buffer_us = f.buffer;
  out.lateness_us = f.lateness;
  out.lead_us = f.lead;
  out.host_jerk_us = f.jerk;
  out.correction_us = f.correction;
  out.vblank_wait_us = f.wait;
  out.trim_us = f.trim;
  if (out.flags & STREAMING_DETAIL_PLANNED) out.error_us = f.error;
  return out;
}
}
