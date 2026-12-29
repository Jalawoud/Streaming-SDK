#pragma once
#include "repair_wire.h"
#include "../../../modules/client/repair_broker.h"
#include <cmath>

namespace external::repair {
inline int32_t plan(void *ctx, const RepairRequest *r, uint32_t previous,
                    RepairDecision *decision, uint32_t *wait) try {
  Bytes in, out;
  append(in, *r);
  Proposal p{};
  if (!call(ctx, video::Repair, in, out, sizeof(p)) || out.size() != sizeof(p) ||
      !Reader(out).read(p) || p.serial != r->serial || p.changed > 1 || p.reserved ||
      !std::isfinite(p.fraction) || !std::isfinite(p.prediction)) return -1;
  const uint32_t gap = r->frame.tags[1] - previous;
  uint32_t flags = COPY_ORIGINAL, ticks = 0;
  if (p.changed) {
    // The shader consumes the phase derived from validated consecutive RTP
    // timestamps. Require the proposed fraction to agree to one RTP tick.
    const uint32_t phase = p.phase - previous;
    if ((r->flags & RX_OBSERVE) || !gap || gap > 4500 ||
        ((r->flags & RX_SCHEDULE) &&
         (p.fraction < .5f || p.fraction > 1.25f ||
          std::abs(double(p.fraction) * gap - phase) > 1.001))) return -1;
    flags |= RUN_REPAIR | CANDIDATE;
  } else if (p.phase || p.fraction != 0) return -1;
  if (p.wait) {
    if (!(r->flags & RX_STALL) || p.prediction <= 1 || p.prediction > 1.75f ||
        !gap || gap > 4500) return -1;
    ticks = uint32_t(std::round(double(p.prediction - 1) * gap));
    if (!ticks) return -1;
    *wait = p.wait;
  } else if (p.prediction != 0) return -1;
  // The same valid_decision() used by the built-in policy now checks the
  // slot's continuity, previous target, hold age, period and stall bounds.
  *decision = {r->abi, r->serial, flags, p.period, p.phase, ticks, p.target, p.earliest};
  return 0;
} catch (...) {
  return -1;
}

inline int32_t render(void *ctx, const StreamingRepairFrameV1 *frame, uint32_t *phase) {
  auto &h = *static_cast<Host *>(ctx);
  const auto *api = reinterpret_cast<const StreamingRepairMediaV1 *>(streaming_repair_broker());
  return api->repair(h.extra, frame, phase);
}
} // namespace external::repair
