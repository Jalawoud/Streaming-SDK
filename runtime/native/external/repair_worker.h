#pragma once
#include "repair_wire.h"

namespace external::repair {
inline bool open(Worker &w, StreamingOpenV1 &base, uint32_t tolerance) {
  StreamingRepairOpenV1 info{base, nullptr, tolerance};
  info.base.size = sizeof(info);
  info.base.flags |= STREAMING_REPAIR_VULKAN_FSR;
  w.context = w.api->open(&info.base);
  return w.context != nullptr;
}

// Only worker-local, zero-initialized storage is exposed to the callback.
// Never echo a pointer, including one a provider substituted in a tail.
inline bool run(Worker &w, Reader &in, Bytes &out) {
  RepairRequest r;
  if (!in.read(r) || in.left() || r.abi != REPAIR_WIRE_V1 || !r.serial) return false;
  StreamingVulkanRepairScheduleV1 schedule{};
  StreamingStallPlanV1 stall{};
  Proposal reply{};
#ifdef _WIN32
  StreamingDxgiRepairFrameV1 request{};
  request.overlap_us = r.overlap;
  auto &f = request.base;
#else
  StreamingAdaptiveRepairFrameV1 request{};
  request.observe_only = !!(r.flags & RX_OBSERVE);
  auto &gpu = request.base;
  gpu.base.wayland.adaptive = !!(r.flags & RX_ADAPTIVE);
  gpu.base.stall = r.flags & RX_STALL ? &stall : nullptr;
  gpu.overlap_us = r.overlap;
  gpu.gpu_decode_us = r.gpu_decode;
  gpu.gpu_draw_us = r.gpu_draw;
  gpu.handoff_us = r.handoff;
  gpu.earliest_us = r.flags & RX_EARLIEST ? &reply.earliest : nullptr;
  auto &f = gpu.base.wayland.base;
#endif
  f.size = sizeof(request);
  f.epoch = r.epoch;
  f.id = r.id;
  f.frame = &r.frame;
  f.previous_target_us = r.previous;
  f.now_us = r.now;
  if (r.flags & RX_SCHEDULE) {
    schedule.base.decoded_us = r.decoded;
    schedule.base.refresh_us = r.refresh;
    f.schedule = &schedule.base;
  }
  auto repair = reinterpret_cast<const StreamingRepairMediaV1 *>(w.api)->repair;
  const auto code = repair(w.context, &f, &reply.phase);
  if (code != 0 && code != 1) return false;
  reply.serial = r.serial;
  reply.changed = uint32_t(code);
  reply.period = schedule.base.source_period_us;
  reply.target = schedule.base.target_us;
  reply.fraction = schedule.fraction;
  reply.wait = stall.wait_us;
  reply.prediction = stall.fraction;
  append(out, reply);
  return true;
}
} // namespace external::repair
