// Presenter-side callbacks. The worker cannot address a GPU object. Even a
// successful draw can replace only this callback's designated surface.
#include "draw_wire.h"
#include <cmath>
#include <cstdio>
#include <memory>
#ifdef _WIN32
#include "draw_d3d_host.h"
#else
#include "draw_gl_host.h"
#endif

namespace external {
namespace {
using namespace drawing;

struct Session {
  Presenter presenter;
  Bytes request, response;
};

bool pack_image(Session &s, const StreamingImageV1 &image) {
  auto &in = s.request;
  const size_t n = pixels(image.width, image.height);
  if (!n || image.kind > STREAMING_IMAGE_SOURCE || image.colour > STREAMING_COLOUR_PQ_BT2020 ||
      sizeof(Image) + n > LIMIT - in.size()) return false;
  Image data{};
  data.id = image.id;
  data.kind = image.kind;
  data.width = image.width;
  data.height = image.height;
  data.colour = image.colour;
  memcpy(data.content, image.content, sizeof(data.content));
  if (image.name) {
    const size_t len = strlen(image.name);
    if (len > 64) return false;
    memcpy(data.name, image.name, len);
  }
  const size_t start = in.size();
  in.resize(start + sizeof(data) + n);
  if (!s.presenter.read(image, in.data() + start + sizeof(data), n, data.format)) return false;
  memcpy(in.data() + start, &data, sizeof(data));
  return true;
}

bool valid(const StreamingLayerV1 &layer) {
  if (layer.size != sizeof(layer) ||
      (layer.flags & ~(STREAMING_LAYER_POINTER | STREAMING_LAYER_FOCUS | STREAMING_LAYER_CURSOR | STREAMING_LAYER_BACK)))
    return false;
  for (float v : layer.area)
    if (!std::isfinite(v) || std::abs(v) > 2.f) return false;
  return true;
}

int32_t paint(void *ctx, const StreamingDrawFrameV1 *frame, StreamingLayerV1 *layer) try {
  auto &s = *static_cast<Session *>(static_cast<Host *>(ctx)->extra);
  const size_t n = pixels(frame->width, frame->height);
  if (!n || !frame->frame || frame->colour > STREAMING_COLOUR_PQ_BT2020 ||
      frame->image_count > MaxImages || (frame->image_count &&
      (!frame->images || frame->image_size < sizeof(StreamingImageV1)))) return -1;
  auto &in = s.request;
  in.clear();
#ifndef _WIN32
  if (!s.presenter.prepare(*frame, layer != nullptr)) return -1;
#endif
  append(in, Frame{*frame->frame, frame->picture, frame->id, frame->target_us, frame->now_us,
                   frame->epoch, frame->width, frame->height, frame->colour, frame->fresh,
                   frame->image_count, s.presenter.format(*frame), 0});
  if (layer) append(in, *layer);
  for (uint32_t i = 0; i < frame->image_count; ++i)
    if (!pack_image(s, *streaming_image(frame, i))) return -1;
  auto &out = s.response;
  out.clear();
  if (!call(ctx, layer ? PaintLayer : PaintEffect, in, out,
            sizeof(int32_t) + (layer ? sizeof(*layer) : 0) + n)) return -1;
  Reader reader(out);
  int32_t changed;
  StreamingLayerV1 next{};
  if (!reader.read(changed) || (changed != 0 && changed != 1) ||
      (layer && (!reader.read(next) || !valid(next))) ||
      reader.left() != (changed ? n : 0)) return -1;
  if (changed && !s.presenter.upload(*frame, reader.take(n), n)) return -1;
  if (layer) *layer = next;
  return changed;
} catch (...) {
  return -1;
}

int32_t effect(void *ctx, const StreamingDrawFrameV1 *frame) {
  return paint(ctx, frame, nullptr);
}

int32_t plan(void *ctx, StreamingEffectPlanV1 *result) try {
  Bytes out;
  StreamingEffectPlanV1 reply{};
  if (!result || result->size != sizeof(reply) ||
      !call(ctx, GetPlan, {}, out, sizeof(reply)) || out.size() != sizeof(reply) ||
      !Reader(out).read(reply) || reply.size != sizeof(reply) ||
      reply.scale > STREAMING_SCALE_SHARP_BILINEAR || reply.deband > 16 || reply.dither > 2) return -1;
  *result = reply;
  return 0;
} catch (...) {
  return -1;
}

int32_t redraw(void *ctx, uint64_t now) try {
  Bytes in, out;
  append(in, now);
  int32_t status;
  if (!call(ctx, GetRedraw, in, out, sizeof(status)) || out.size() != sizeof(status) ||
      !Reader(out).read(status) || (status != 0 && status != 1)) return -1;
  return status;
} catch (...) {
  return -1;
}

void viewport(void *ctx, StreamingViewportV1 *area) try {
  Bytes in, out;
  append(in, *area);
  // An empty viewport disables this provider through the normal host check.
  *area = {};
  if (call(ctx, GetViewport, in, out, sizeof(*area)) && out.size() == sizeof(*area))
    Reader(out).read(*area);
} catch (...) {
  *area = {};
}

} // namespace

bool draw_table(StreamingDrawPlanV1 &api, uint64_t callbacks, uint32_t capabilities) {
  using namespace drawing;
  auto &table = api.draw;
  if (capabilities == STREAMING_DRAW_PLAN) {
    if (callbacks != Plan) return false;
    table.base.size = sizeof(api);
    table.base.reset = nullptr;
    api.plan = plan;
    return true;
  }
  if (capabilities & ~(STREAMING_DRAW_PICTURE | STREAMING_DRAW_PREVIOUS)) return false;
  if (!(callbacks & (Layer | Effect | Viewport)) || (callbacks & ~(Layer | Effect | Viewport | Redraw)))
    return false;
  table.base.size = sizeof(table);
  table.layer = callbacks & Layer ? paint : nullptr;
  table.effect = callbacks & Effect ? effect : nullptr;
  table.viewport = callbacks & Viewport ? viewport : nullptr;
  table.redraw = callbacks & Redraw ? redraw : nullptr;
  return true;
}

bool draw_open(Host &h, const StreamingDrawOpenV1 &info) {
  if (h.capabilities == STREAMING_DRAW_PLAN)
    return info.backend == STREAMING_DRAW_PLANNING && !info.device;
  auto s = std::make_unique<Session>();
  if (!s->presenter.open(h, info)) return false;
#ifdef _WIN32
  std::fprintf(stderr, "[draw] isolated callback rendering on software D3D11 WARP\n");
#else
  std::fprintf(stderr, "[draw] isolated callback rendering on software Mesa llvmpipe\n");
#endif
  h.extra = s.release();
  return true;
}

void draw_close(Host &h) {
  delete static_cast<Session *>(h.extra);
  h.extra = nullptr;
}
} // namespace external
