// Test-only observer of the retained Vulkan layer, immediately before it
// reaches the compositor. No staging buffers cross the sandbox boundary.
#if __has_include(<vulkan/vulkan_core.h>)
#include "../external/draw_wire.h"
#include "../../../modules/client/draw_inputs.h"
#include "../../../modules/client/pyro/present.h"
#include "../external/draw_gl_host.h"

namespace {
struct Probe {
  LayerInput input;
  external::VulkanUpload vk;
  uint8_t *pixels;
  size_t length;
  bool captured = false;
};
int32_t capture(void *opaque, const StreamingDrawFrameV1 *frame, StreamingLayerV1 *layer) {
  auto &p = *static_cast<Probe *>(opaque);
  auto context = *static_cast<const StreamingVulkanBrokerFrame *>(frame->context);
  if (!p.pixels) {
    // Exercise the normal composite. Only a visible layer may lend a view.
    auto result = p.input.run(p.input.context, frame, layer);
    const auto *sample = context.layer;
    const bool visible = layer->area[2] > 0 && layer->area[3] > 0 && (!frame->fresh || result);
    p.captured = result >= 0 && sample && sample->completion &&
                 bool(sample->image) == visible && bool(sample->view) == visible;
    return result;
  }
  // Explicitly request the private target, including on a retained frame
  // after sampling the shared allocation directly.
  context.layer = nullptr;
  auto request = *frame;
  request.context = &context;
  auto result = p.input.run(p.input.context, &request, layer);
  if (result < 0) return result;
  StreamingImageV1 src{};
  src.texture = frame->target;
  src.width = frame->width;
  src.height = frame->height;
  auto copy = *frame;
  copy.images = &src;
  copy.image_size = sizeof(src);
  copy.image_count = 1;
  uint32_t type = 0;
  p.captured = p.vk.prepare_read(copy) && p.vk.read(0, src, p.pixels, p.length, type) && type == 0;
  return result;
}
}

extern "C" int streaming_test_vk_layer(StreamingDisplay *d, DrawInputs *in,
                                        const StreamingFrameMeta *frame, uint8_t *pixels, size_t length) {
  if (!in || in->layers != 1 || (!pixels && length)) return -1;
  Probe p{in->layer[0], {}, pixels, length};
  if (pixels && !p.vk.open(streaming_display_draw_device(d))) return -1;
  in->layer[0].run = capture;
  in->layer[0].context = &p;
  streaming_display_set_draw(d, in, frame->tags[0], 0);
  int result = streaming_display_draw_frame(d, 0, 0.f, nullptr, 0, 0, 0, 0, nullptr, -1, frame);
  streaming_display_set_draw(d, nullptr, 0, 0);
  in->layer[0].context = p.input.context;
  in->layer[0].run = p.input.run;
  return p.captured ? result : -1;
}
#endif
