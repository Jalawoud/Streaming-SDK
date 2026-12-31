#pragma once
#include "../../../client/include/draw_vulkan.h"

// Private presenter-to-broker handoff. The external worker sees only
// checked pixels or dedicated images. The presenter remains the sole owner of recording,
// queue submission, semaphore waits and command buffer reuse.
struct StreamingVulkanBrokerFrame {
  StreamingVulkanFrameV1 base;
  void *owner;
  bool (*submit)(void *owner, VkCommandBuffer command);
  // Optional tail for transferring a dedicated external image. The public
  // command and device ABI is unchanged. Older presenters still use pixels.
  uint32_t graphics_family;
};
