#pragma once
#include "../../../client/include/draw_vulkan.h"

// Private presenter-to-broker handoff. The external worker only receives
// the resulting pixels. The presenter remains the sole owner of recording,
// queue submission, semaphore waits and command buffer reuse.
struct StreamingVulkanBrokerFrame {
  StreamingVulkanFrameV1 base;
  void *owner;
  bool (*submit)(void *owner, VkCommandBuffer command);
};
