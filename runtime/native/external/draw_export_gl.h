#pragma once
#include "draw_shared_gl.h"
#include <dlfcn.h>
#include <fcntl.h>
#include <SDL_video.h>
#if __has_include(<vulkan/vulkan_core.h>)
#include <vulkan/vulkan_core.h>
namespace external::drawing {
// Common allocation rules for an existing Vulkan presenter or a private
// device supplying dedicated allocations to isolated GL contexts.
struct VulkanExport {
  VkInstance instance{};
  VkDevice device{};
  VkPhysicalDevice physical{};
  PFN_vkGetInstanceProcAddr get{};
  PFN_vkGetDeviceProcAddr proc{};
  VkPhysicalDeviceMemoryProperties properties{};

  template<class T> T vk(const char *name) { return reinterpret_cast<T>(get(instance, name)); }
  template<class T> T dev(const char *name) { return reinterpret_cast<T>(proc(device, name)); }
  bool allocate(Share &spec, DrawFd &fd, VkImage *keep_image = nullptr, VkDeviceMemory *keep_memory = nullptr) {
    constexpr auto kind = VK_EXTERNAL_MEMORY_HANDLE_TYPE_OPAQUE_FD_BIT;
    VkExternalMemoryImageCreateInfo external{};
    external.sType = VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO;
    external.handleTypes = kind;
    VkImageCreateInfo ci{};
    ci.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    ci.pNext = &external;
    ci.imageType = VK_IMAGE_TYPE_2D;
    ci.format = spec.format ? VK_FORMAT_A2B10G10R10_UNORM_PACK32 : VK_FORMAT_R8G8B8A8_UNORM;
    ci.extent = {spec.width, spec.height, 1};
    ci.mipLevels = ci.arrayLayers = 1;
    ci.samples = VK_SAMPLE_COUNT_1_BIT;
    ci.tiling = VK_IMAGE_TILING_OPTIMAL;
    ci.usage = VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT | VK_IMAGE_USAGE_SAMPLED_BIT |
               VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    auto query = vk<PFN_vkGetPhysicalDeviceImageFormatProperties2>("vkGetPhysicalDeviceImageFormatProperties2");
    if (!query) return false;
    VkPhysicalDeviceExternalImageFormatInfo ext{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_EXTERNAL_IMAGE_FORMAT_INFO,
                                               nullptr, kind};
    VkPhysicalDeviceImageFormatInfo2 info{VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_IMAGE_FORMAT_INFO_2,
                                          &ext, ci.format, ci.imageType, ci.tiling, ci.usage, ci.flags};
    VkExternalImageFormatProperties support{};
    support.sType = VK_STRUCTURE_TYPE_EXTERNAL_IMAGE_FORMAT_PROPERTIES;
    VkImageFormatProperties2 formats{};
    formats.sType = VK_STRUCTURE_TYPE_IMAGE_FORMAT_PROPERTIES_2;
    formats.pNext = &support;
    if (query(physical, &info, &formats) != VK_SUCCESS ||
        !(support.externalMemoryProperties.externalMemoryFeatures & VK_EXTERNAL_MEMORY_FEATURE_EXPORTABLE_BIT) ||
        spec.width > formats.imageFormatProperties.maxExtent.width ||
        spec.height > formats.imageFormatProperties.maxExtent.height) return false;
    VkImage image{};
    if (dev<PFN_vkCreateImage>("vkCreateImage")(device, &ci, nullptr, &image) != VK_SUCCESS) return false;
    VkMemoryRequirements req{};
    dev<PFN_vkGetImageMemoryRequirements>("vkGetImageMemoryRequirements")(device, image, &req);
    VkMemoryDedicatedAllocateInfo dedicated{};
    dedicated.sType = VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO;
    dedicated.image = image;
    VkExportMemoryAllocateInfo exportable{};
    exportable.sType = VK_STRUCTURE_TYPE_EXPORT_MEMORY_ALLOCATE_INFO;
    exportable.pNext = &dedicated;
    exportable.handleTypes = kind;
    VkMemoryAllocateInfo ai{};
    ai.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    ai.pNext = &exportable;
    ai.allocationSize = req.size;
    VkDeviceMemory memory{};
    auto export_fd = dev<PFN_vkGetMemoryFdKHR>("vkGetMemoryFdKHR");
    for (uint32_t i = 0; i < properties.memoryTypeCount; ++i) {
      if (!export_fd || req.size > (128u << 20) || (spec.allocation && spec.allocation != req.size)) break;
      if (!(req.memoryTypeBits & (1u << i)) ||
          !(properties.memoryTypes[i].propertyFlags & VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT)) continue;
      ai.memoryTypeIndex = i;
      if (dev<PFN_vkAllocateMemory>("vkAllocateMemory")(device, &ai, nullptr, &memory) != VK_SUCCESS) break;
      if (dev<PFN_vkBindImageMemory>("vkBindImageMemory")(device, image, memory, 0) != VK_SUCCESS) break;
      VkMemoryGetFdInfoKHR desc{VK_STRUCTURE_TYPE_MEMORY_GET_FD_INFO_KHR, nullptr, memory, kind};
      int out = -1;
      if (export_fd(device, &desc, &out) == VK_SUCCESS) {
        fd.fd = out;
        spec.allocation = req.size;
        if (keep_image && keep_memory) {
          *keep_image = image;
          *keep_memory = memory;
          return true;
        }
      }
      break;
    }
    dev<PFN_vkDestroyImage>("vkDestroyImage")(device, image, nullptr);
    if (memory) dev<PFN_vkFreeMemory>("vkFreeMemory")(device, memory, nullptr);
    return fd.fd >= 0;
  }
};

// Vulkan is an optional allocation API here, never a second presenter.
// Import each dedicated allocation into GL on both sides. The imported
// references keep it alive after the allocation device is released.
struct ExportGL : VulkanExport {
  void *loader = dlopen("libvulkan.so.1", RTLD_LOCAL | RTLD_NOW);
  ~ExportGL() {
    if (device) dev<PFN_vkDestroyDevice>("vkDestroyDevice")(device, nullptr);
    if (instance) vk<PFN_vkDestroyInstance>("vkDestroyInstance")(instance, nullptr);
    if (loader) dlclose(loader);
  }
  bool open(const uint8_t *uuid) {
    if (!loader) return false;
    get = reinterpret_cast<decltype(get)>(dlsym(loader, "vkGetInstanceProcAddr"));
    if (!get) return false;
    VkApplicationInfo app{};
    app.sType = VK_STRUCTURE_TYPE_APPLICATION_INFO;
    app.apiVersion = VK_API_VERSION_1_1;
    VkInstanceCreateInfo ci{};
    ci.sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO;
    ci.pApplicationInfo = &app;
    auto create = vk<PFN_vkCreateInstance>("vkCreateInstance");
    if (!create || create(&ci, nullptr, &instance) != VK_SUCCESS) return false;
    proc = vk<PFN_vkGetDeviceProcAddr>("vkGetDeviceProcAddr");
    auto enumerate = vk<PFN_vkEnumeratePhysicalDevices>("vkEnumeratePhysicalDevices");
    auto query = vk<PFN_vkGetPhysicalDeviceProperties2>("vkGetPhysicalDeviceProperties2");
    uint32_t n = 32;
    VkPhysicalDevice devices[32];
    if (!proc || !enumerate || !query || enumerate(instance, &n, devices) != VK_SUCCESS) return false;
    for (uint32_t i = 0; i < n; ++i) {
      VkPhysicalDeviceIDProperties id{};
      id.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_ID_PROPERTIES;
      VkPhysicalDeviceProperties2 props{};
      props.sType = VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_PROPERTIES_2;
      props.pNext = &id;
      query(devices[i], &props);
      if (props.properties.apiVersion >= VK_API_VERSION_1_1 && !memcmp(id.deviceUUID, uuid, 16)) {
        physical = devices[i];
        break;
      }
    }
    if (!physical) return false;
    vk<PFN_vkGetPhysicalDeviceMemoryProperties>("vkGetPhysicalDeviceMemoryProperties")(physical, &properties);
    VkQueueFamilyProperties families[32];
    n = 32;
    vk<PFN_vkGetPhysicalDeviceQueueFamilyProperties>("vkGetPhysicalDeviceQueueFamilyProperties")(physical, &n, families);
    float priority = 0;
    VkDeviceQueueCreateInfo q{};
    q.sType = VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO;
    while (q.queueFamilyIndex < n && !(families[q.queueFamilyIndex].queueFlags & VK_QUEUE_GRAPHICS_BIT))
      ++q.queueFamilyIndex;
    if (q.queueFamilyIndex == n) return false;
    q.queueCount = 1;
    q.pQueuePriorities = &priority;
    const char *ext = VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME;
    VkDeviceCreateInfo dc{};
    dc.sType = VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO;
    dc.queueCreateInfoCount = dc.enabledExtensionCount = 1;
    dc.pQueueCreateInfos = &q;
    dc.ppEnabledExtensionNames = &ext;
    return vk<PFN_vkCreateDevice>("vkCreateDevice")(physical, &dc, nullptr, &device) == VK_SUCCESS;
  }
};
}
#endif
