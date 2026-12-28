#pragma once

#include "draw_wire.h"

#if defined(__linux__) && __has_include(<vulkan/vulkan_core.h>)
#include "draw_vulkan.h"
#include "../../../modules/client/pyro/draw_readback.h"
#include <dlfcn.h>

namespace external {

// All device access stays in the presenter. Each overlay and effect has
// separate upload storage per retired draw slot. Readback storage is shared
// across slots because the trusted presenter submits and waits for that
// part of the command buffer before the worker receives any pixel data.
class VulkanUpload {
  struct Slot {
    VkBuffer buffer{};
    VkDeviceMemory memory{};
    void *mapped{};
    size_t capacity{};
  } uploads[STREAMING_VULKAN_DRAW_SLOTS][2]{}, download{};

  struct Input {
    VkImage image{};
    VkFormat format{};
    uint32_t width{}, height{};
    size_t offset{};
  } images[drawing::MaxImages]{};
  size_t count{};

  VkDevice device{};
  VkPhysicalDeviceMemoryProperties properties{};
  PFN_vkCreateBuffer create{};
  PFN_vkDestroyBuffer destroy{};
  PFN_vkGetBufferMemoryRequirements requirements{};
  PFN_vkAllocateMemory allocate{};
  PFN_vkFreeMemory release{};
  PFN_vkBindBufferMemory bind{};
  PFN_vkMapMemory map{};
  PFN_vkUnmapMemory unmap{};
  PFN_vkCmdCopyBufferToImage copy{};
  PFN_vkCmdCopyImageToBuffer readImage{};
  PFN_vkCmdPipelineBarrier barrier{};

  static uint32_t encoding(VkFormat type) {
    switch (type) {
      case VK_FORMAT_R8G8B8A8_UNORM:
      case VK_FORMAT_B8G8R8A8_UNORM: return 0;
      case VK_FORMAT_A2B10G10R10_UNORM_PACK32:
      case VK_FORMAT_A2R10G10B10_UNORM_PACK32: return 1;
      default: return 2;
    }
  }

  // Vulkan is top down. The isolated GL renderer expects bottom-up RGBA8
  // or GL_UNSIGNED_INT_2_10_10_10_REV (red occupies the low ten bits).
  // Both row inversion and channel exchange are their own inverse.
  static void transfer(uint8_t *dst, const uint8_t *src, uint32_t width,
                       uint32_t height, VkFormat type) {
    const size_t stride = size_t(width) * 4;
    const bool reversed = type == VK_FORMAT_B8G8R8A8_UNORM || type == VK_FORMAT_A2R10G10B10_UNORM_PACK32;
    const unsigned bits = encoding(type) ? 10 : 8;
    const uint32_t mask = (1u << bits) - 1;
    for (uint32_t y = 0; y < height; ++y) {
      auto *row = dst + y * stride;
      const auto *from = src + (height - y - 1) * stride;
      if (!reversed) {
        std::memcpy(row, from, stride);
        continue;
      }
      for (size_t pos = 0; pos < stride; pos += 4) {
        // IPC payloads need not be naturally aligned.
        uint32_t pixel;
        std::memcpy(&pixel, from + pos, sizeof(pixel));
        const uint32_t change = (pixel ^ (pixel >> (bits * 2))) & mask;
        pixel ^= change | (change << (bits * 2));
        std::memcpy(row + pos, &pixel, sizeof(pixel));
      }
    }
  }

  void clear(Slot &slot) {
    if (slot.mapped) unmap(device, slot.memory);
    if (slot.buffer) destroy(device, slot.buffer, nullptr);
    if (slot.memory) release(device, slot.memory, nullptr);
    slot = {};
  }

  bool prepare(Slot &slot, size_t bytes, VkBufferUsageFlags usage) {
    if (slot.capacity >= bytes) return true;
    clear(slot);
    VkBufferCreateInfo info{};
    info.sType = VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO;
    info.size = bytes;
    info.usage = usage;
    VkBuffer buffer{};
    if (create(device, &info, nullptr, &buffer) != VK_SUCCESS) return false;
    slot.buffer = buffer;
    VkMemoryRequirements req{};
    requirements(device, buffer, &req);
    constexpr auto flags = VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT;
    for (uint32_t i = 0; i < properties.memoryTypeCount; ++i) {
      if (!(req.memoryTypeBits & (1u << i)) ||
          (properties.memoryTypes[i].propertyFlags & flags) != flags) continue;
      VkMemoryAllocateInfo allocation{};
      allocation.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
      allocation.memoryTypeIndex = i;
      allocation.allocationSize = req.size;
      VkDeviceMemory memory{};
      if (allocate(device, &allocation, nullptr, &memory) != VK_SUCCESS) continue;
      slot.memory = memory;
      void *pixels{};
      if (bind(device, buffer, memory, 0) != VK_SUCCESS ||
          map(device, memory, 0, bytes, 0, &pixels) != VK_SUCCESS) break;
      slot.mapped = pixels;
      slot.capacity = bytes;
      return true;
    }
    clear(slot);
    return false;
  }

 public:
  VulkanUpload() = default;
  VulkanUpload(const VulkanUpload &) = delete;
  VulkanUpload &operator=(const VulkanUpload &) = delete;
  ~VulkanUpload() {
    for (auto &pair : uploads)
      for (auto &slot : pair) clear(slot);
    clear(download);
  }

  bool open(const void *resource) {
    auto *api = static_cast<const StreamingVulkanDeviceV1 *>(resource);
    if (device || !api || api->size < sizeof(*api) || !api->get_proc ||
        !api->device || !api->physical || !api->instance) return false;
    // Memory properties are queried at instance scope, not through
    // vkGetDeviceProcAddr. Use only the presenter's already-loaded loader.
    auto loader = dlopen("libvulkan.so.1", RTLD_NOW | RTLD_NOLOAD);
    if (!loader) return false;
    auto proc = reinterpret_cast<PFN_vkGetInstanceProcAddr>(dlsym(loader, "vkGetInstanceProcAddr"));
    auto query = proc ? reinterpret_cast<PFN_vkGetPhysicalDeviceMemoryProperties>(
        proc(api->instance, "vkGetPhysicalDeviceMemoryProperties")) : nullptr;
    if (query) query(api->physical, &properties);
    dlclose(loader);
    if (!query) return false;
#define STREAMING_RESOLVE(member, command) \
    member = reinterpret_cast<PFN_##command>(api->get_proc(api->device, #command)); \
    if (!member) return false
    STREAMING_RESOLVE(create, vkCreateBuffer);
    STREAMING_RESOLVE(destroy, vkDestroyBuffer);
    STREAMING_RESOLVE(requirements, vkGetBufferMemoryRequirements);
    STREAMING_RESOLVE(allocate, vkAllocateMemory);
    STREAMING_RESOLVE(release, vkFreeMemory);
    STREAMING_RESOLVE(bind, vkBindBufferMemory);
    STREAMING_RESOLVE(map, vkMapMemory);
    STREAMING_RESOLVE(unmap, vkUnmapMemory);
    STREAMING_RESOLVE(copy, vkCmdCopyBufferToImage);
    STREAMING_RESOLVE(readImage, vkCmdCopyImageToBuffer);
    STREAMING_RESOLVE(barrier, vkCmdPipelineBarrier);
#undef STREAMING_RESOLVE
    device = api->device;
    return true;
  }

  uint32_t format(const StreamingDrawFrameV1 &frame) const {
    auto *target = static_cast<const StreamingVulkanImageV1 *>(frame.target);
    if (!target || target->size < sizeof(*target) || !target->image) return 2;
    return encoding(target->format);
  }

  bool prepare_read(const StreamingDrawFrameV1 &frame) {
    count = 0;
    auto *recording = static_cast<const StreamingVulkanFrameV1 *>(frame.context);
    if (!device || !recording || recording->size < sizeof(*recording) ||
        !recording->command || recording->slot >= STREAMING_VULKAN_DRAW_SLOTS ||
        !drawing::pixels(frame.width, frame.height) || format(frame) > 1) return false;
    if (!frame.image_count) return true;
    if (recording->size != sizeof(StreamingVulkanBrokerFrame) || !frame.images ||
        frame.image_size < sizeof(StreamingImageV1) || frame.image_count > drawing::MaxImages)
      return false;
    auto *broker = static_cast<const StreamingVulkanBrokerFrame *>(frame.context);
    if (!broker->owner || !broker->submit) return false;

    size_t total = 0;
    const size_t available = LIMIT - sizeof(drawing::Frame) - sizeof(StreamingLayerV1)
                             - sizeof(drawing::Image) * frame.image_count;
    for (uint32_t i = 0; i < frame.image_count; ++i) {
      const auto *image = streaming_image(&frame, i);
      auto *src = static_cast<const StreamingVulkanImageV1 *>(image->texture ? image->texture : image->view);
      const size_t bytes = drawing::pixels(image->width, image->height);
      if (!src || src->size < sizeof(*src) || !src->image || encoding(src->format) > 1 ||
          !bytes || bytes > available - total) return false;
      images[i] = {src->image, src->format, image->width, image->height, total};
      total += bytes;
    }
    if (!prepare(download, total, VK_BUFFER_USAGE_TRANSFER_DST_BIT)) return false;
    VkCommandBuffer cmd = recording->command;
    VkMemoryBarrier memory{};
    memory.sType = VK_STRUCTURE_TYPE_MEMORY_BARRIER;
    memory.srcAccessMask = VK_ACCESS_MEMORY_WRITE_BIT;
    memory.dstAccessMask = VK_ACCESS_TRANSFER_READ_BIT;
    barrier(cmd, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT, 0,
            1, &memory, 0, nullptr, 0, nullptr);
    for (uint32_t i = 0; i < frame.image_count; ++i) {
      const auto &src = images[i];
      VkBufferImageCopy region{};
      region.bufferOffset = src.offset;
      region.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
      region.imageExtent = {src.width, src.height, 1};
      readImage(cmd, src.image, VK_IMAGE_LAYOUT_GENERAL, download.buffer, 1, &region);
    }
    memory.srcAccessMask = VK_ACCESS_TRANSFER_WRITE_BIT;
    memory.dstAccessMask = VK_ACCESS_HOST_READ_BIT;
    barrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_HOST_BIT, 0,
            1, &memory, 0, nullptr, 0, nullptr);
    if (!broker->submit(broker->owner, cmd)) return false;
    count = frame.image_count;
    return true;
  }

  bool read(size_t index, const StreamingImageV1 &image, uint8_t *dest, size_t bytes, uint32_t &type) {
    if (index >= count || !dest) return false;
    const auto &src = images[index];
    if (src.width != image.width || src.height != image.height ||
        bytes != drawing::pixels(src.width, src.height)) return false;
    type = encoding(src.format);
    transfer(dest, static_cast<const uint8_t *>(download.mapped) + src.offset,
             src.width, src.height, src.format);
    return true;
  }

  bool upload(const StreamingDrawFrameV1 &frame, const uint8_t *rgba, size_t bytes, bool layer = true) {
    auto *recording = static_cast<const StreamingVulkanFrameV1 *>(frame.context);
    auto *target = static_cast<const StreamingVulkanImageV1 *>(frame.target);
    if (!device || !recording || recording->size < sizeof(*recording) ||
        !recording->command || recording->slot >= STREAMING_VULKAN_DRAW_SLOTS ||
        format(frame) > 1 || !rgba || !bytes ||
        bytes != drawing::pixels(frame.width, frame.height)) return false;
    auto &slot = uploads[recording->slot][layer];
    if (!prepare(slot, bytes, VK_BUFFER_USAGE_TRANSFER_SRC_BIT)) return false;
    transfer(static_cast<uint8_t *>(slot.mapped), rgba, frame.width, frame.height, target->format);
    VkBufferImageCopy region{};
    region.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    region.imageExtent = {frame.width, frame.height, 1};
    copy(recording->command, slot.buffer, target->image, VK_IMAGE_LAYOUT_GENERAL, 1, &region);
    return true;
  }
};
} // namespace external
#else
namespace external {
struct VulkanUpload {
  bool open(const void *) { return false; }
  uint32_t format(const StreamingDrawFrameV1 &) const { return 2; }
  bool prepare_read(const StreamingDrawFrameV1 &) { return false; }
  bool read(size_t, const StreamingImageV1 &, uint8_t *, size_t, uint32_t &) { return false; }
  bool upload(const StreamingDrawFrameV1 &, const uint8_t *, size_t, bool = true) { return false; }
};
} // namespace external
#endif
