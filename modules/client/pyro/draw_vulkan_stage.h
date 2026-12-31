#pragma once
#include "../draw_inputs.h"
#include "draw_readback.h"
#include <array>
#include <chrono>
#include <cmath>
#include <string>

namespace streaming_vk {
// All callbacks and command recording are synchronous on the owning thread.
// Storage shared by submissions is ordered on the graphics queue. Uploads and
// descriptor updates are instead indexed by an already retired fence.
struct PluginPass {
  DrawInputs *inputs;
  uint64_t id, now;
  const StreamingFrameMeta *meta;
};
struct PluginStage {
  StreamingVulkanDeviceV1 deviceInfo{};
  Composite composite{};
  uint32_t epoch{};
  uint64_t tick{}, previousId{};
  unsigned latest{};
  bool hasPrevious{};
  struct Surface {
    Image texture{};
    StreamingVulkanImageV1 info{};
    template<class Display>
    void create(Display &d, VkFormat format, VkExtent2D size) {
      if (texture.view) return;
      d.createImage(texture, size, format, VK_IMAGE_USAGE_TRANSFER_DST_BIT |
                    VK_IMAGE_USAGE_TRANSFER_SRC_BIT | VK_IMAGE_USAGE_SAMPLED_BIT |
                    VK_IMAGE_USAGE_COLOR_ATTACHMENT_BIT);
      info = {sizeof(info), texture.image, texture.view, format};
    }
  } original[2], projected, effect, placed;
  struct Layer {
    Surface surface{};
    std::string id;
    uint64_t raised{};
    StreamingLayerV1 state{sizeof(state)};
    bool valid{};
    unsigned level() const {
      auto f = state.flags;
      return f & STREAMING_LAYER_CURSOR ? 3 :
          f & (STREAMING_LAYER_POINTER | STREAMING_LAYER_FOCUS) ? 2 : f & STREAMING_LAYER_BACK ? 0 : 1;
    }
  } layers[STREAMING_MAX_DRAWS];
  struct Source {
    Surface surface{};
    VkBuffer staging{};
    VkDeviceMemory memory{};
    VkExtent2D extent{};
    uint64_t id{};
    std::string owner;
    bool uploaded{};

    template<class Display> void release(Display &d) {
      d.release(surface.texture);
      vkDestroyBuffer(d.device, staging, nullptr);
      vkFreeMemory(d.device, memory, nullptr);
      *this = {};
    }
    template<class Display>
    int read(Display &d, VkCommandBuffer cmd, SourceInput &in, uint64_t now,
             StreamingImageV1 &out) {
      StreamingSourceImageV1 src{sizeof(src)};
      int result = in.read(in.context, now, &src);
      if (result <= 0) return result;
      if (result != 1 || !src.width || !src.height || src.width > STREAMING_MAX_SOURCE_EDGE ||
          src.height > STREAMING_MAX_SOURCE_EDGE || !!src.pixels == !!src.view) return -1;
      out = {STREAMING_IMAGE_SOURCE, src.width, src.height, STREAMING_COLOUR_SRGB,
             in.name, src.id, {0, 0, 1, 1}, src.view, src.view};
      if (src.view) {
        auto *image = static_cast<const StreamingVulkanImageV1 *>(src.view);
        return image->size >= sizeof(*image) && image->view && image->image ? 1 : -1;
      }
      if (src.stride < src.width * 4 ||
          (src.format != STREAMING_SOURCE_RGBA8 && src.format != STREAMING_SOURCE_BGRA8)) return -1;
      const auto format = src.format == STREAMING_SOURCE_RGBA8 ?
          VK_FORMAT_R8G8B8A8_UNORM : VK_FORMAT_B8G8R8A8_UNORM;
      const VkDeviceSize bytes = VkDeviceSize(src.width) * src.height * 4;
      if (extent.width != src.width || extent.height != src.height || surface.info.format != format) {
        release(d);
        extent = {src.width, src.height};
        surface.create(d, format, extent);
        VkBufferCreateInfo ci{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
        ci.size = bytes;
        ci.usage = VK_BUFFER_USAGE_TRANSFER_SRC_BIT;
        VK(vkCreateBuffer(d.device, &ci, nullptr, &staging));
        VkMemoryRequirements req;
        vkGetBufferMemoryRequirements(d.device, staging, &req);
        d.allocate(memory, req, VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT |
                                VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
        VK(vkBindBufferMemory(d.device, staging, memory, 0));
      }
      out.texture = out.view = &surface.info;
      if (uploaded && id == src.id && owner == in.name) return 1;
      void *mapped;
      VK(vkMapMemory(d.device, memory, 0, bytes, 0, &mapped));
      for (uint32_t y = 0; y < src.height; ++y)
        std::memcpy(static_cast<uint8_t *>(mapped) + size_t(y) * src.width * 4,
                    src.pixels + size_t(y) * src.stride, src.width * 4);
      vkUnmapMemory(d.device, memory);
      auto image = surface.info.image;
      transition(cmd, image, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
                 0, 0, VK_PIPELINE_STAGE_2_TRANSFER_BIT, VK_ACCESS_2_TRANSFER_WRITE_BIT);
      VkBufferImageCopy copy{};
      copy.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
      copy.imageExtent = {src.width, src.height, 1};
      vkCmdCopyBufferToImage(cmd, staging, image, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &copy);
      barrier(cmd, surface, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL);
      uploaded = true;
      id = src.id;
      owner = in.name;
      return 1;
    }
  } sources[STREAMING_VULKAN_DRAW_SLOTS][STREAMING_MAX_SOURCES];

  template<class Display>
  void clear(Display &d) {
    for (auto *s : {&original[0], &original[1], &projected, &effect, &placed}) {
      d.release(s->texture);
      *s = {};
    }
    for (auto &layer : layers) {
      d.release(layer.surface.texture);
      layer = {};
    }
    for (auto &set : sources)
      for (auto &source : set) source.release(d);
    hasPrevious = false;
    ++epoch;
  }
  static void barrier(VkCommandBuffer cmd, const Surface &surface, VkImageLayout from,
                      VkImageLayout to) {
    transition(cmd, surface.info.image, from, to,
               VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, VK_ACCESS_2_MEMORY_WRITE_BIT,
               VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT,
               VK_ACCESS_2_MEMORY_READ_BIT | VK_ACCESS_2_MEMORY_WRITE_BIT);
  }
  // The external GL allocation stays in GENERAL layout. Acquire it only
  // around the final sample, after clipping and sorting every visible layer.
  static void ownership(VkCommandBuffer cmd, VkImage image, uint32_t family, bool acquire) {
    VkImageMemoryBarrier2 b{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER_2};
    b.oldLayout = b.newLayout = VK_IMAGE_LAYOUT_GENERAL;
    b.image = image;
    b.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    b.srcQueueFamilyIndex = acquire ? VK_QUEUE_FAMILY_EXTERNAL : family;
    b.dstQueueFamilyIndex = acquire ? family : VK_QUEUE_FAMILY_EXTERNAL;
    if (acquire) {
      b.dstStageMask = VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT;
      b.dstAccessMask = VK_ACCESS_2_SHADER_SAMPLED_READ_BIT;
    } else {
      b.srcStageMask = VK_PIPELINE_STAGE_2_FRAGMENT_SHADER_BIT;
      b.srcAccessMask = VK_ACCESS_2_SHADER_SAMPLED_READ_BIT;
    }
    VkDependencyInfo dep{VK_STRUCTURE_TYPE_DEPENDENCY_INFO};
    dep.imageMemoryBarrierCount = 1;
    dep.pImageMemoryBarriers = &b;
    vkCmdPipelineBarrier2(cmd, &dep);
  }
  static bool area(float *a) {
    for (unsigned i = 0; i < 4; ++i)
      if (!std::isfinite(a[i])) return false;
    for (unsigned i = 0; i < 2; ++i) {
      const float end = std::min(1.f, a[i] + a[i+2]);
      a[i] = std::max(0.f, a[i]);
      a[i+2] = std::max(0.f, end - a[i]);
    }
    return true;
  }
  static StreamingViewportV1 fit(const StreamingViewportV1 &view, VkExtent2D size) {
    auto shown = view;
    const float scale = std::min(view.destination[2] / view.source[2],
                                 view.destination[3] / view.source[3]);
    for (unsigned i = 0; i < 2; ++i) {
      const float n = float(i ? size.height : size.width);
      const float pixels = std::max(1.f, std::round(view.source[i+2] * scale * n));
      shown.destination[i] = std::round((view.destination[i] + view.destination[i+2]*.5f)
                                        * n - pixels*.5f) / n;
      shown.destination[i+2] = pixels / n;
    }
    return shown;
  }
  template<class Fn>
  static int invoke(uint64_t &cpu, Fn callback) {
    using namespace std::chrono;
    auto start = steady_clock::now();
    int result = callback();
    cpu = duration_cast<microseconds>(steady_clock::now() - start).count();
    return result;
  }
  template<class Display>
  void run(Display &d, const PluginPass &pass, VkCommandBuffer cmd,
           Image &target, VkPipeline video, const Settings &settings,
           Slot &slot, unsigned index) {
    auto &in = *pass.inputs;
    require(in.layers <= STREAMING_MAX_DRAWS && in.sources <= STREAMING_MAX_SOURCES,
            "invalid Vulkan plugin count");
    ++tick;
    in.ran = 1;
    in.shown = fit(in.view, d.extent);
    const StreamingViewportV1 full{{0, 0, 1, 1}, {0, 0, 1, 1}};
    const StreamingFrameMeta generated{};
    // For the trusted isolation adapter only. Normal Vulkan callbacks
    // retain the existing frame prefix and record on the current buffer.
    struct Readback {
      Display &display;
      Slot &slot;
      VkCommandBuffer cmd;
      bool failed = false;
    } readback{d, slot, cmd};
    StreamingVulkanBrokerFrame context{{sizeof(context), index, cmd}, &readback,
        [](void *opaque, VkCommandBuffer command) {
          auto &r = *static_cast<Readback *>(opaque);
          if (r.failed || command != r.cmd) return false;
          try {
            r.display.submitReadback(r.slot, command);
            return true;
          } catch (...) {
            // Do not throw across the plugin callback. Fail recording
            // immediately on return, before any more commands are appended.
            r.failed = true;
            return false;
          }
        }, d.qci[0].queueFamilyIndex, nullptr};
    StreamingDrawFrameV1 frame{};
    frame.size = sizeof(frame);
    frame.epoch = epoch;
    frame.frame = pass.meta ? pass.meta : &generated;
    // Projected frames share a feedback sentinel, but their pixels differ.
    frame.id = pass.id == UINT64_MAX ? UINT64_MAX - tick : pass.id;
    frame.now_us = pass.now;
    frame.width = d.extent.width;
    frame.height = d.extent.height;
    frame.colour = d.hdr ? STREAMING_COLOUR_PQ_BT2020 : STREAMING_COLOUR_SRGB;
    frame.context = &context;
    frame.picture = full;
    StreamingImageV1 images[STREAMING_MAX_SOURCES+2]{};
    frame.image_size = sizeof(StreamingImageV1);
    unsigned n = 0;
    for (unsigned i=0; i<in.sources; ++i) {
      auto &src = in.source[i];
      src.result = sources[index][i].read(d, cmd, src, pass.now, images[2+n]);
      n += src.result == 1;
    }

    // Render a clean post-FSR picture, preserving source history across
    // generated images. Barriers order shared surfaces across graphics submits.
    auto clean = settings;
    if (in.plan.size) {
      if (in.effect.run || in.plan.size != sizeof(in.plan) ||
          in.plan.scale > STREAMING_SCALE_SHARP_BILINEAR || in.plan.deband > 16 ||
          in.plan.dither > 2) {
        in.effect.result = -1;
      } else {
        clean.effectScale = in.plan.scale;
        clean.effectDeband = in.plan.deband;
        const bool rgb10 = d.format.format == VK_FORMAT_A2B10G10R10_UNORM_PACK32 ||
                           d.format.format == VK_FORMAT_A2R10G10B10_UNORM_PACK32;
        clean.effectAmplitude = in.plan.dither / (rgb10 ? 1023.f : 255.f);
        in.effect.result = 1;
        if (!in.moves && !in.layers && !in.sources) {
          // Fuse with conversion and the ordinary HUD pass. No intermediate
          // color attachment or CPU transfer for a plan by itself.
          vkCmdPushConstants(cmd, d.layout, videoStages, 0, sizeof clean, &clean);
          d.render(cmd, target, d.extent, video);
          return;
        }
      }
    }
    clean.w = clean.h = 0;
    clean.graph = -1;
    vkCmdPushConstants(cmd, d.layout, videoStages, 0, sizeof clean, &clean);
    const bool real = !streaming_generated(frame.frame);
    const bool keep = real && (in.effect.flags & STREAMING_DRAW_PREVIOUS);
    auto *picture = keep ? &original[latest ^ 1] : &projected;
    picture->create(d, d.format.format, d.extent);
    d.render(cmd, picture->texture, d.extent, video);
    constexpr auto general = VK_IMAGE_LAYOUT_GENERAL;
    constexpr auto sampled = VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
    constexpr auto attachment = VK_IMAGE_LAYOUT_COLOR_ATTACHMENT_OPTIMAL;
    constexpr auto discard = VK_IMAGE_LAYOUT_UNDEFINED;
    barrier(cmd, *picture, attachment, general);
    const auto colour = frame.colour;
    auto describe = [&](Surface &s, uint32_t kind, uint64_t id) {
      StreamingImageV1 image{kind, frame.width, frame.height, colour, nullptr, id,
                      {}, &s.info, &s.info};
      std::copy_n(frame.picture.destination, 4, image.content);
      return image;
    };
    auto &fx = in.effect;
    if (fx.run) {
      unsigned first = 1;
      if ((fx.flags & STREAMING_DRAW_PREVIOUS) && hasPrevious)
        images[first--] = describe(original[latest], STREAMING_IMAGE_PREVIOUS, previousId);
      images[first] = describe(*picture, STREAMING_IMAGE_PICTURE, frame.id);
      frame.images = images + first;
      frame.image_count = n + 2 - first;
      effect.create(d, d.format.format, d.extent);
      barrier(cmd, effect, discard, general);
      frame.target = &effect.info;
      fx.result = invoke(fx.cpu_us, [&] { return fx.run(fx.context, &frame); });
      require(!readback.failed, "Vulkan effect readback failed");
      if (fx.result == 1) {
        barrier(cmd, effect, general, general);
        picture = &effect;
      }
    }
    if (keep) {
      latest ^= 1;
      previousId = frame.id;
      hasPrevious = true;
    }
    frame.picture = in.shown;
    auto viewport = in.shown;
    for (unsigned i=0; i<in.layers; ++i) {
      if (!in.moves || !(in.layer[i].flags & STREAMING_DRAW_PICTURE)) continue;
      // The layer sees the effect and placement, never another overlay.
      placed.create(d, d.format.format, d.extent);
      barrier(cmd, *picture, general, sampled);
      barrier(cmd, placed, discard, attachment);
      composite.render(cmd, placed.info.view, clean, slot, 3+index, picture->info.view,
                       viewport.source, viewport.destination, nullptr, 0, nullptr);
      barrier(cmd, *picture, sampled, general);
      barrier(cmd, placed, attachment, general);
      picture = &placed;
      viewport = full;
      break;
    }
    images[1] = describe(*picture, STREAMING_IMAGE_PICTURE, frame.id);
    frame.colour = STREAMING_COLOUR_SRGB;
    struct Visible { Layer *layer; LayerInput *input; StreamingVulkanLayer sample; };
    std::array<Visible, STREAMING_MAX_DRAWS> stack{};
    unsigned count = 0;
    for (unsigned i=0; i<in.layers; ++i) {
      auto &input = in.layer[i];
      // IDs are stable for a session. Failed providers can disappear from
      // the active input array without shifting the remaining surfaces.
      auto *l = std::find_if(std::begin(layers), std::end(layers),
                             [&](const Layer &l) { return l.id.empty() || l.id == input.id; });
      require(l != std::end(layers), "no free Vulkan plugin layer");
      l->id = input.id;
      auto &s = l->surface;
      s.create(d, VK_FORMAT_R8G8B8A8_UNORM, d.extent);
      frame.fresh = !l->valid;
      if (frame.fresh) {
        barrier(cmd, s, discard, general);
        VkClearColorValue clear{};
        vkCmdClearColorImage(cmd, s.info.image, general, &clear, 1, &color);
        barrier(cmd, s, general, general);
      } else {
        barrier(cmd, s, sampled, general);
      }
      const bool wants = input.flags & STREAMING_DRAW_PICTURE;
      frame.images = images + (wants ? 1 : 2);
      frame.image_count = n + wants;
      frame.target = &s.info;
      auto state = l->state;
      // Only our broker fills this loan. A speculative command retires on
      // the prediction fence, independent of presenting the guessed frame.
      StreamingVulkanLayer sample{cmd == d.speculative ? d.rendered : slot.fence, {}, {}};
      context.layer = &sample;
      input.result = invoke(input.cpu_us, [&] { return input.run(input.context, &frame, &state); });
      context.layer = nullptr;
      require(!readback.failed, "Vulkan layer readback failed");
      barrier(cmd, s, general, sampled);
      if (!area(state.area)) input.result = -1;
      if (input.result < 0 || input.result > 1) {
        l->valid = false;
        continue;
      }
      state.size = sizeof(state);
      l->state = state;
      if (input.raise || frame.fresh) l->raised = tick;
      l->valid = state.area[2] > 0 && state.area[3] > 0 && (l->valid || input.result == 1);
      if (l->valid) stack[count++] = {l, &input, sample};
    }
    std::sort(stack.begin(), stack.begin()+count, [](const Visible &x, const Visible &y) {
      auto &a = *x.layer, &b = *y.layer;
      if (a.level() != b.level()) return a.level() < b.level();
      if (a.raised != b.raised) return a.raised < b.raised;
      return a.id < b.id;
    });
    uint32_t bottomUp = 0;
    VkImageView views[STREAMING_MAX_DRAWS];
    float areas[4*STREAMING_MAX_DRAWS];
    for (unsigned i=0; i<count; ++i) {
      auto &l = *stack[i].layer;
      auto &input = *stack[i].input;
      input.shown = l.state.flags;
      input.order = i;
      std::copy_n(l.state.area, 4, input.area);
      std::copy_n(l.state.area, 4, areas + 4*i);
      const auto &sample = stack[i].sample;
      if (sample.view && sample.image) {
        ownership(cmd, sample.image, context.graphics_family, true);
        views[i] = sample.view;
        bottomUp |= 1u << i;
      } else {
        views[i] = l.surface.info.view;
      }
    }
    barrier(cmd, *picture, general, sampled);
    transition(cmd, target.image, discard, attachment,
               VK_PIPELINE_STAGE_2_ALL_COMMANDS_BIT, 0,
               VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT, VK_ACCESS_2_COLOR_ATTACHMENT_WRITE_BIT);
    composite.render(cmd, target.view, settings, slot, index, picture->info.view,
                     viewport.source, viewport.destination, views, count, areas, bottomUp);
    for (unsigned i=0; i<count; ++i) {
      if (bottomUp & (1u << i)) ownership(cmd, stack[i].sample.image, context.graphics_family, false);
    }
    barrier(cmd, *picture, sampled, general);
  }
};
} // namespace streaming_vk
