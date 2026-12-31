// Executes inside the library's isolated worker. The private device is never
// the presenter's. Draw and filter callbacks in one library share one process.
#include "draw_wire.h"
#include "pixel_surface.h"
#ifndef STREAMING_MEDIA_HEADLESS
#include <memory>
#ifdef _WIN32
#include "draw_d3d_worker.h"
#elif defined(__APPLE__)
#include "draw_apple_worker.h"
#else
#include "draw_gl_worker.h"
#endif
#include "chain_draw_worker.h"
#endif

namespace external {
#ifndef STREAMING_MEDIA_HEADLESS
namespace {
using namespace drawing;

bool render(Worker &w, Canvas &canvas, const StreamingDrawMediaV1 &api, bool layer, Reader &in, Bytes &out,
            const PixelSurface &output) {
  Frame req;
  StreamingLayerV1 state{};
  if (!in.read(req) || req.count > MaxImages || req.colour > STREAMING_COLOUR_PQ_BT2020 ||
      (layer && (!api.layer || !in.read(state))) || (!layer && !api.effect)) return false;
  const size_t bytes = pixels(req.width, req.height);
  const bool shared = req.generation != 0;
#ifdef STREAMING_APPLE_SURFACE_WORKER
  if (!bytes || (shared && (layer || req.count || !canvas.matches(req)))) return false;
#else
  if (!bytes || (shared && !layer && req.count != 1)) return false;
#endif
  Image images[MaxImages];
  StreamingImageV1 views[MaxImages]{};
  for (uint32_t i = 0; i < req.count; ++i) {
    auto &image = images[i];
    if (!in.read(image) || image.kind > STREAMING_IMAGE_SOURCE || image.colour > STREAMING_COLOUR_PQ_BT2020 ||
        image.name[64]) return false;
    const size_t size = pixels(image.width, image.height);
    if (!size || ((layer || !shared) && size > in.left())) return false;
    auto &view = views[i];
    view.kind = image.kind;
    view.width = image.width;
    view.height = image.height;
    view.colour = image.colour;
    view.name = image.name[0] ? image.name : nullptr;
    view.id = image.id;
    memcpy(view.content, image.content, sizeof(view.content));
    if (shared && !layer) {
      if (image.width != req.width || image.height != req.height || image.format != req.format ||
          image.kind != STREAMING_IMAGE_PICTURE || !canvas.acquire(req, view)) return false;
    } else if (!canvas.image(i, view, in.take(size), size, image.format)) return false;
  }
  if (in.left()) return false;
  StreamingDrawFrameV1 f{};
  f.size = sizeof(f);
  f.epoch = req.epoch;
  f.id = req.id;
  f.frame = &req.meta;
  f.target_us = req.target_us;
  f.now_us = req.now_us;
  f.width = req.width;
  f.height = req.height;
  f.colour = req.colour;
  f.fresh = req.fresh;
  f.picture = req.picture;
  f.images = views;
  f.image_count = req.count;
  f.image_size = sizeof(*views);
  if (shared && layer && !canvas.acquire_layer(req)) return false;
  if (!canvas.begin(f, layer, req.format, shared)) return false;
  if (!layer && chain::Scope::active) {
    chain::Scope::active->draw = &f;
    chain::Scope::active->format = req.format;
  }
  const StreamingLayerV1 prior = state;
  const int32_t changed = layer ? api.layer(w.context, &f, &state) : api.effect(w.context, &f);
  if (shared && !canvas.complete(layer, changed)) return false;
  if (layer) canvas.contents.painted(shared, req.fresh, changed);
  append(out, changed);
  if (layer) append(out, state);
  if (shared || (changed != 0 && changed != 1)) return true;
  const auto region = updates(req.width, req.height, layer ? &prior : nullptr, state, changed != 0, req.fresh != 0);
  if (!region.bytes()) return true;
  if (layer && region.bytes() <= output.size)
    return canvas.read(f, true, output.data, region.bytes(), region);
  const size_t offset = out.size();
  out.resize(offset + region.bytes());
  return canvas.read(f, layer, out.data() + offset, region.bytes(), region);
}
} // namespace
#endif

uint64_t draw_callbacks(const StreamingMediaV1 *api) {
  using namespace drawing;
  if (api->size < sizeof(StreamingDrawMediaV1)) return 0;
  const auto &draw = *reinterpret_cast<const StreamingDrawMediaV1 *>(api);
  if (api->capabilities == STREAMING_DRAW_PLAN) {
    if (api->size < sizeof(StreamingDrawPlanV1) || !planning_only(api) || draw.layer ||
        draw.effect || draw.viewport || draw.redraw ||
        !reinterpret_cast<const StreamingDrawPlanV1 *>(api)->plan) return 0;
    return Plan;
  }
#ifdef STREAMING_MEDIA_HEADLESS
  // This worker cannot service any callback requiring a graphics device.
  return 0;
#else
  return uint64_t(!!draw.layer) * Layer | uint64_t(!!draw.effect) * Effect |
         uint64_t(!!draw.viewport) * Viewport | uint64_t(!!draw.redraw) * Redraw;
#endif
}

bool draw_open(Worker &w, StreamingDrawOpenV1 &info) {
  if (w.api->capabilities == STREAMING_DRAW_PLAN) {
    info.device = nullptr;
    info.backend = STREAMING_DRAW_PLANNING;
    w.context = w.api->open(&info.base);
    return w.context != nullptr;
  }
#ifdef STREAMING_MEDIA_HEADLESS
  return false;
#else
  auto canvas = std::make_unique<drawing::Canvas>();
  const auto &api = *reinterpret_cast<const StreamingDrawMediaV1 *>(w.api);
  if (!canvas->open(info, api.effect != nullptr)) return false;
  w.context = w.api->open(&info.base);
  if (!w.context) return false;
#ifdef STREAMING_APPLE_SURFACE_WORKER
  if (w.metal && (!w.prepare_metal || !w.prepare_metal(w.context))) w.metal = nullptr;
#endif
  w.extra = canvas.release();
  return true;
#endif
}

void draw_close(Worker &w) {
#ifdef STREAMING_MEDIA_HEADLESS
  if (w.context) w.api->close(w.context);
#else
  std::unique_ptr<drawing::Canvas> canvas(static_cast<drawing::Canvas *>(w.extra));
  if ((!canvas || canvas->current()) && w.context) w.api->close(w.context);
#endif
  w.extra = w.context = nullptr;
}

bool draw_reset(Worker &w) {
#ifndef STREAMING_MEDIA_HEADLESS
  if (w.extra && !static_cast<drawing::Canvas *>(w.extra)->current()) return false;
#endif
  if (w.api->reset) w.api->reset(w.context);
  return true;
}

bool draw_call(Worker &w, uint32_t op, Reader &in, Bytes &out, const PixelSurface &output) {
  using namespace drawing;
  if (!w.extra) {
    if (op != GetPlan || in.left() || w.api->capabilities != STREAMING_DRAW_PLAN) return false;
    StreamingEffectPlanV1 result{sizeof(result), 0, 0, 0};
    if (reinterpret_cast<const StreamingDrawPlanV1 *>(w.api)->plan(w.context, &result) != 0) return false;
    append(out, result);
    return true;
  }
#ifdef STREAMING_MEDIA_HEADLESS
  return false;
#else
  auto &canvas = *static_cast<Canvas *>(w.extra);
  if (!canvas.current()) return false;
  const auto &api = *reinterpret_cast<const StreamingDrawMediaV1 *>(w.api);
  switch (op) {
#ifdef STREAMING_APPLE_SURFACE_WORKER
  case PaintMetal: {
    Frame req{};
    uint32_t generation = 0;
    if (!w.gpu_effect || !w.metal || !canvas.staged || !canvas.result || !in.read(req) ||
        !in.read(generation) || in.left() || req.count || !canvas.matches(req) ||
        generation != canvas.inputSpec.generation || req.format != canvas.inputSpec.format)
      return false;
    StreamingDrawFrameV1 f{};
    f.size = sizeof(f);
    f.frame = &req.meta;
    f.epoch = req.epoch;
    f.id = req.id;
    f.width = req.width;
    f.height = req.height;
    f.colour = req.colour;
    f.picture = req.picture;
    f.now_us = req.now_us;
    f.target_us = req.target_us;
    append(out, w.metal(w.context, &f, canvas.staged, canvas.result));
    return true;
  }
  case ShareInput:
#endif
  case ShareLayer:
  case ShareTextures: {
    Share spec{};
    spec.op = op;
    if ((op == ShareLayer ? !api.layer : !api.effect) ||
        !in.read(reinterpret_cast<uint8_t *>(&spec) + 8, sizeof(spec) - 8) || in.left() || !spec.generation ||
        !pixels(spec.width, spec.height))
      return false;
#ifdef STREAMING_APPLE_SURFACE_WORKER
    if (op == ShareInput) {
      const bool imported = canvas.input(spec);
      append(out, uint8_t(imported && w.gpu_effect && w.metal));
      return true;
    }
#endif
    append(out, uint8_t(canvas.share(spec)));
    return true;
  }
  case GetRedraw: {
    uint64_t now;
    if (!api.redraw || !in.read(now) || in.left()) return false;
    append(out, api.redraw(w.context, now));
    return true;
  }
  case GetViewport: {
    StreamingViewportV1 area;
    if (!api.viewport || !in.read(area) || in.left()) return false;
    api.viewport(w.context, &area);
    append(out, area);
    return true;
  }
  case PaintLayer:
  case PaintEffect:
    return render(w, canvas, api, op == PaintLayer, in, out, output);
  default:
    return false;
  }
#endif
}

} // namespace external
