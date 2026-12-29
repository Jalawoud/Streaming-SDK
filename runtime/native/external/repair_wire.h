#pragma once
#include "video_wire.h"
#include "../../../modules/client/core-repair/wire.h"

namespace external::repair {
inline bool policy(uint32_t caps) {
  return (caps & STREAMING_REPAIR_VULKAN_FSR) &&
         !(caps & ~(STREAMING_REPAIR_VULKAN_FSR | STREAMING_REPAIR_DEADLINE_SWAP));
}

// The provider cannot choose whether to retain textures, the shader passes,
// the device, or the renderer. Return only timing decisions for this serial.
struct Proposal {
  uint32_t serial, changed, phase, period;
  uint64_t target, earliest;
  uint32_t wait;
  float fraction, prediction;
  uint32_t reserved;
};
static_assert(sizeof(Proposal) == 48);
} // namespace external::repair
