#pragma once

#include "draw_wire.h"

#if defined(__linux__) && __has_include(<vulkan/vulkan_core.h>)
#include "draw_vulkan.h"
#include "draw_export_gl.h"
#include "../../../modules/client/pyro/draw_readback.h"
#include <dlfcn.h>

namespace external {

// All device access stays in the presenter. Each overlay and effect has
// separate upload storage per retired draw slot. Readback storage is shared
// across slots because the trusted presenter submits and waits for that
// part of the command buffer before the worker receives any pixel data.
// Vulkan is top down. The compositor flips a shared overlay at sampling
// time. Other transfers flip during a GPU blit. A layer receives
// only its own output. A single-picture effect also receives a separate
// copy of its authorized input. Never export a presenter image or queue.
class ExternalImages : private drawing::VulkanExport {
  struct Surface {
    VkImage image{};
    VkDeviceMemory memory{};
  } input, output;
  VkImageView layerView{};
  VkFence sampled{};
  bool staleTarget{};
  PFN_vkCmdPipelineBarrier barrier{};
  PFN_vkCmdClearColorImage clear{};
  PFN_vkCmdBlitImage blit{};
  bool rgba{}, bgra{}, rgb10{}, bgr10{};
  static constexpr VkImageLayout general = VK_IMAGE_LAYOUT_GENERAL;
  static constexpr VkImageSubresourceRange range{VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};

  void reset() {
    // The normal close path drains the display first. A failed callback
    // can also remove a provider between frames, before slot retirement.
    if (sampled && !retire(true)) {
      dev<PFN_vkDeviceWaitIdle>("vkDeviceWaitIdle")(device);
      sampled = {};
    }
    if (layerView) dev<PFN_vkDestroyImageView>("vkDestroyImageView")(device, layerView, nullptr);
    layerView = {};
    staleTarget = false;
    for (auto *s : {&input, &output}) {
      if (s->image) dev<PFN_vkDestroyImage>("vkDestroyImage")(device, s->image, nullptr);
      if (s->memory) dev<PFN_vkFreeMemory>("vkFreeMemory")(device, s->memory, nullptr);
      *s = {};
    }
  }

  static const StreamingVulkanBrokerFrame *broker(const StreamingDrawFrameV1 &frame) {
    auto *b = static_cast<const StreamingVulkanBrokerFrame *>(frame.context);
    return b && b->base.size == sizeof(*b) && b->owner && b->submit && b->base.command &&
           b->base.slot < STREAMING_VULKAN_DRAW_SLOTS ? b : nullptr;
  }

  static const StreamingVulkanImageV1 *source(const StreamingImageV1 &image) {
    return static_cast<const StreamingVulkanImageV1 *>(image.texture ? image.texture : image.view);
  }

  void transition(const StreamingVulkanBrokerFrame &b, VkImage image, bool acquire, bool initialize = false) {
    VkImageMemoryBarrier x{};
    x.sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER;
    x.oldLayout = initialize ? VK_IMAGE_LAYOUT_UNDEFINED : general;
    x.newLayout = general;
    x.srcQueueFamilyIndex = acquire ? VK_QUEUE_FAMILY_EXTERNAL : b.graphics_family;
    x.dstQueueFamilyIndex = acquire ? b.graphics_family : VK_QUEUE_FAMILY_EXTERNAL;
    if (initialize) x.srcQueueFamilyIndex = x.dstQueueFamilyIndex = VK_QUEUE_FAMILY_IGNORED;
    x.srcAccessMask = initialize || acquire ? 0 : VK_ACCESS_TRANSFER_READ_BIT | VK_ACCESS_TRANSFER_WRITE_BIT;
    x.dstAccessMask = initialize ? VK_ACCESS_TRANSFER_WRITE_BIT : acquire ?
                      VK_ACCESS_TRANSFER_READ_BIT | VK_ACCESS_TRANSFER_WRITE_BIT : 0;
    x.image = image;
    x.subresourceRange = range;
    barrier(b.base.command, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_ALL_COMMANDS_BIT,
            0, 0, nullptr, 0, nullptr, 1, &x);
  }

  bool transfer(const StreamingDrawFrameV1 &frame, VkImage shared, VkImage local, bool publish) {
    const auto &b = *broker(frame);
    transition(b, shared, true);
    VkImageBlit region{};
    region.srcSubresource = region.dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    region.srcOffsets[0].y = int32_t(frame.height);
    region.srcOffsets[1] = {int32_t(frame.width), 0, 1};
    region.dstOffsets[1] = {int32_t(frame.width), int32_t(frame.height), 1};
    blit(b.base.command, publish ? local : shared, general, publish ? shared : local, general,
         1, &region, VK_FILTER_NEAREST);
    transition(b, shared, false);
    // Wait on the presenter's own submission before the GL worker may
    // access its allocation again. No worker-provided synchronization.
    return b.submit(b.owner, b.base.command);
  }

  bool available(const StreamingDrawFrameV1 &frame) const {
    const auto *dst = static_cast<const StreamingVulkanImageV1 *>(frame.target);
    return barrier && clear && blit && broker(frame) && dst && dst->size >= sizeof(*dst) && dst->image;
  }

 public:
  ~ExternalImages() { reset(); }
  void init(const StreamingVulkanDeviceV1 &api, PFN_vkGetInstanceProcAddr lookup,
            const VkPhysicalDeviceMemoryProperties &props) {
    get = lookup;
    proc = api.get_proc;
    instance = api.instance;
    physical = api.physical;
    device = api.device;
    properties = props;
    if (!get || !dev<PFN_vkGetMemoryFdKHR>("vkGetMemoryFdKHR")) return;
    auto formats = vk<PFN_vkGetPhysicalDeviceFormatProperties>("vkGetPhysicalDeviceFormatProperties");
    if (!formats) return;
    auto supported = [&](VkFormat format) {
      VkFormatProperties support{};
      formats(physical, format, &support);
      const auto flags = VK_FORMAT_FEATURE_BLIT_SRC_BIT | VK_FORMAT_FEATURE_BLIT_DST_BIT;
      return (support.optimalTilingFeatures & flags) == flags;
    };
    rgba = supported(VK_FORMAT_R8G8B8A8_UNORM);
    bgra = rgba && supported(VK_FORMAT_B8G8R8A8_UNORM);
    rgb10 = supported(VK_FORMAT_A2B10G10R10_UNORM_PACK32);
    bgr10 = rgb10 && supported(VK_FORMAT_A2R10G10B10_UNORM_PACK32);
    barrier = dev<PFN_vkCmdPipelineBarrier>("vkCmdPipelineBarrier");
    clear = dev<PFN_vkCmdClearColorImage>("vkCmdClearColorImage");
    blit = dev<PFN_vkCmdBlitImage>("vkCmdBlitImage");
  }

  bool layer_eligible(const StreamingDrawFrameV1 &frame) const {
    return rgba && available(frame) &&
           static_cast<const StreamingVulkanImageV1 *>(frame.target)->format == VK_FORMAT_R8G8B8A8_UNORM;
  }

  bool eligible(const StreamingDrawFrameV1 &frame, const StreamingImageV1 &image) const {
    const auto *src = source(image);
    if (!available(frame) || !src || src->size < sizeof(*src) || !src->image ||
        src->format != static_cast<const StreamingVulkanImageV1 *>(frame.target)->format ||
        image.colour != frame.colour) return false;
    switch (src->format) {
      case VK_FORMAT_R8G8B8A8_UNORM: return rgba;
      case VK_FORMAT_B8G8R8A8_UNORM: return bgra;
      case VK_FORMAT_A2B10G10R10_UNORM_PACK32: return rgb10;
      case VK_FORMAT_A2R10G10B10_UNORM_PACK32: return bgr10;
      default: return false;
    }
  }

  int offer(Host &host, drawing::Share spec, const StreamingDrawFrameV1 &frame) {
    reset();
    const bool layer = spec.op == drawing::ShareLayer;
    if (layer ? !layer_eligible(frame) :
        spec.op != drawing::ShareTextures || frame.image_count != 1 ||
        !eligible(frame, *streaming_image(&frame, 0))) return 0;
    auto query = vk<PFN_vkGetPhysicalDeviceProperties2>("vkGetPhysicalDeviceProperties2");
    if (!query) return 0;
    VkPhysicalDeviceIDProperties id{};
    id.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES;
    VkPhysicalDeviceProperties2 info{};
    info.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2;
    info.pNext = &id;
    query(physical, &info);
    memcpy(spec.device, id.deviceUUID, sizeof(spec.device));
    drawing::DrawFd a, z;
    if ((!layer && !allocate(spec, a, &input.image, &input.memory)) ||
        !allocate(spec, z, &output.image, &output.memory)) {
      reset();
      return 0;
    }
    if (layer) {
      VkImageViewCreateInfo view{};
      view.sType = VK_STRUCTURE_TYPE_IMAGE_VIEW_CREATE_INFO;
      view.image = output.image;
      view.viewType = VK_IMAGE_VIEW_TYPE_2D;
      view.format = VK_FORMAT_R8G8B8A8_UNORM;
      view.subresourceRange = range;
      // A driver that cannot sample the image can still copy it on the GPU.
      auto create = dev<PFN_vkCreateImageView>("vkCreateImageView");
      VkImageView candidate{};
      if (create && create(device, &view, nullptr, &candidate) == VK_SUCCESS) layerView = candidate;
    }
    const auto &b = *broker(frame);
    VkClearColorValue zero{};
    for (VkImage image : {input.image, output.image}) {
      if (!image) continue;
      transition(b, image, false, true);
      clear(b.base.command, image, general, &zero, 1, &range);
      transition(b, image, false);
    }
    if (!b.submit(b.owner, b.base.command)) return -1;
    const int accepted = streaming_draw_share(host.channel, reinterpret_cast<const uint8_t *>(&spec),
                                              layer ? UINTPTR_MAX : uintptr_t(a.fd), uintptr_t(z.fd));
    if (accepted != 1) reset();
    return accepted;
  }

  bool publish(const StreamingDrawFrameV1 &frame, const StreamingImageV1 &image) {
    return input.image && eligible(frame, image) && transfer(frame, input.image, source(image)->image, true);
  }

  bool retire(bool wait) {
    if (!sampled) return true;
    // The fence belongs to the presenter's previous submission. It is
    // never imported or signalled by an external provider.
    auto done = dev<PFN_vkWaitForFences>("vkWaitForFences");
    if (done(device, 1, &sampled, VK_TRUE, wait ? 32000000 : 0) != VK_SUCCESS) return false;
    sampled = {};
    return true;
  }

  bool lend(const StreamingDrawFrameV1 &frame, bool visible) {
    const auto *b = broker(frame);
    if (!layerView || !b || !b->layer || !b->layer->completion || sampled) return false;
    staleTarget = true;
    if (visible) {
      b->layer->image = output.image;
      b->layer->view = layerView;
      sampled = b->layer->completion;
    }
    return true;
  }

  bool copy(const StreamingDrawFrameV1 &frame, bool changed) {
    // A caller can request a private target after sampling directly.
    // Refresh it even if the provider retained the last frame.
    if (!changed && !staleTarget) return true;
    const auto *dst = static_cast<const StreamingVulkanImageV1 *>(frame.target);
    if (!output.image || !available(frame) || !transfer(frame, output.image, dst->image, false))
      return false;
    staleTarget = false;
    return true;
  }
};

class VulkanUpload {
  ExternalImages external;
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
    if (query) {
      query(api->physical, &properties);
      external.init(*api, proc, properties);
    }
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

  bool layer_eligible(const StreamingDrawFrameV1 &frame) const { return external.layer_eligible(frame); }
  int share(Host &host, drawing::Share spec, const StreamingDrawFrameV1 &frame) {
    return external.offer(host, spec, frame);
  }
  bool eligible(const StreamingDrawFrameV1 &frame, const StreamingImageV1 &image) const {
    return format(frame) <= 1 && external.eligible(frame, image);
  }
  bool publish(const StreamingDrawFrameV1 &frame, const StreamingImageV1 &image) {
    return external.publish(frame, image);
  }
  bool consume(const StreamingDrawFrameV1 &frame, bool changed) { return external.copy(frame, changed); }
  bool retire(bool wait) { return external.retire(wait); }
  bool lend(const StreamingDrawFrameV1 &frame, bool visible) { return external.lend(frame, visible); }

  bool prepare_read(const StreamingDrawFrameV1 &frame) {
    count = 0;
    auto *recording = static_cast<const StreamingVulkanFrameV1 *>(frame.context);
    if (!device || !recording || recording->size < sizeof(*recording) ||
        !recording->command || recording->slot >= STREAMING_VULKAN_DRAW_SLOTS ||
        !drawing::pixels(frame.width, frame.height) || format(frame) > 1) return false;
    if (!frame.image_count) return true;
    if (recording->size < offsetof(StreamingVulkanBrokerFrame, graphics_family) || !frame.images ||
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

  bool upload(const StreamingDrawFrameV1 &frame, const uint8_t *rgba, size_t bytes, bool layer, drawing::Region r) {
    auto *recording = static_cast<const StreamingVulkanFrameV1 *>(frame.context);
    auto *target = static_cast<const StreamingVulkanImageV1 *>(frame.target);
    if (!device || !recording || recording->size < sizeof(*recording) ||
        !recording->command || recording->slot >= STREAMING_VULKAN_DRAW_SLOTS ||
        format(frame) > 1 || !rgba || !bytes ||
        !r.inside(frame.width, frame.height) || bytes != r.bytes()) return false;
    auto &slot = uploads[recording->slot][layer];
    if (!prepare(slot, bytes, VK_BUFFER_USAGE_TRANSFER_SRC_BIT)) return false;
    transfer(static_cast<uint8_t *>(slot.mapped), rgba, r.w, r.h, target->format);
    VkBufferImageCopy region{};
    region.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    region.imageOffset = {int32_t(r.x), int32_t(r.y), 0};
    region.imageExtent = {r.w, r.h, 1};
    copy(recording->command, slot.buffer, target->image, VK_IMAGE_LAYOUT_GENERAL, 1, &region);
    return true;
  }
};
} // namespace external
#else
namespace external {
struct VulkanUpload {
  bool layer_eligible(const StreamingDrawFrameV1 &) const { return false; }
  int share(Host &, drawing::Share, const StreamingDrawFrameV1 &) { return 0; }
  bool eligible(const StreamingDrawFrameV1 &, const StreamingImageV1 &) const { return false; }
  bool publish(const StreamingDrawFrameV1 &, const StreamingImageV1 &) { return false; }
  bool consume(const StreamingDrawFrameV1 &, bool) { return false; }
  bool retire(bool) { return true; }
  bool lend(const StreamingDrawFrameV1 &, bool) { return false; }
  bool open(const void *) { return false; }
  uint32_t format(const StreamingDrawFrameV1 &) const { return 2; }
  bool prepare_read(const StreamingDrawFrameV1 &) { return false; }
  bool read(size_t, const StreamingImageV1 &, uint8_t *, size_t, uint32_t &) { return false; }
  bool upload(const StreamingDrawFrameV1 &, const uint8_t *, size_t, bool, drawing::Region) { return false; }
};
} // namespace external
#endif
