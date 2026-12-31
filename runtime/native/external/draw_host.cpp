// Presenter-side callbacks. Only dedicated surfaces can be shared. Even a
// successful draw can replace only this callback's designated surface.
#include "draw_wire.h"
#include <cmath>
#include <cstdio>
#include <memory>
#ifdef _WIN32
#include "draw_d3d_host.h"
#else
#include "draw_gl_host.h"
#include "../../../modules/client/draw_inputs.h"
#endif

namespace external {
namespace {
using namespace drawing;

struct Session {
  Presenter presenter;
  Bytes request, response;
  Share current{};
  bool shared = false;

  int connect(Host &h, uint32_t width, uint32_t height, uint32_t format) {
    if (current.width != width || current.height != height || current.format != format) {
      shared = false;
      current = {h.instance, ShareTextures, width, height, format, current.generation + 1, 0, {}};
      if (!current.generation) return -1;
      const int result = presenter.share(h, current);
      shared = result == 1;
      if (result < 0) return -1;
      std::fprintf(stderr, "[draw] %ux%u %s\n", width, height,
                   shared ? "shared GPU textures" : "sharing unavailable, using pixel transfer");
    }
    return shared ? 1 : 0;
  }

  int prepare(Host &h, const StreamingDrawFrameV1 &frame) {
    if (frame.image_count != 1 || !h.next.empty() || !streaming_draw_authorized(h.channel)) return 0;
    const auto &image = *streaming_image(&frame, 0);
    if (image.kind != STREAMING_IMAGE_PICTURE || image.width != frame.width ||
        image.height != frame.height || !presenter.eligible(frame, image)) return 0;
    const auto format = presenter.format(frame);
    if (connect(h, frame.width, frame.height, format) < 0) return -1;
    return !shared ? 0 : presenter.publish(image) ? 1 : -1;
  }
};

bool pack_image(Session &s, const StreamingImageV1 &image, bool shared) {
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
  if (shared) { data.format = s.current.format; append(in, data); return true; }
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
  const int route = layer ? 0 : s.prepare(*static_cast<Host *>(ctx), *frame);
  if (route < 0) return -1;
  const bool shared = route == 1;
  append(in, Frame{*frame->frame, frame->picture, frame->id, frame->target_us, frame->now_us,
                   frame->epoch, frame->width, frame->height, frame->colour, frame->fresh,
                   frame->image_count, s.presenter.format(*frame), shared ? s.current.generation : 0});
  if (layer) append(in, *layer);
  for (uint32_t i = 0; i < frame->image_count; ++i)
    if (!pack_image(s, *streaming_image(frame, i), shared)) return -1;
  auto &out = s.response;
  out.clear();
  if (!call(ctx, layer ? PaintLayer : PaintEffect, in, out,
            sizeof(int32_t) + (layer ? sizeof(*layer) : 0) + (shared ? 0 : n))) return -1;
  Reader reader(out);
  int32_t changed;
  StreamingLayerV1 next{};
  if (!reader.read(changed) || (changed != 0 && changed != 1) ||
      (layer && (!reader.read(next) || !valid(next))) ||
      reader.left() != (changed && !shared ? n : 0)) return -1;
  if (shared) return s.presenter.consume(*frame, changed != 0) ? changed : -1;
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

#ifndef _WIN32
extern "C" int streaming_external_gl_surfaces(const EffectInput *in, unsigned w, unsigned h,
                                             unsigned *names) try {
  if (in->run != effect || !drawing::pixels(w, h)) return 0;
  auto &host = *static_cast<Host *>(in->context);
  auto &s = *static_cast<Session *>(host.extra);
  const bool changed = s.current.width != w || s.current.height != h;
  if (!host.next.empty() || !streaming_draw_authorized(host.channel) ||
      !s.presenter.desktop() || s.connect(host, w, h, 0) != 1) return 0;
  if (changed) std::fprintf(stderr, "[draw] direct GL capture and composite\n");
  s.presenter.surfaces(names);
  return 1;
} catch (...) {
  return 0;
}
#endif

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
  std::fprintf(stderr, "[draw] isolated callback rendering on private D3D11 device\n");
#else
  std::fprintf(stderr, "[draw] isolated callback rendering on private EGL context\n");
#endif
  h.extra = s.release();
  return true;
}

#ifdef _WIN32
extern "C" int streaming_external_capture(StreamingEffectFn run, void *ctx) {
  if (run != effect || !ctx) return 0;
  const auto &h = *static_cast<const Host *>(ctx);
  return h.next.empty() && streaming_draw_authorized(h.channel);
}

// The Windows fixture must distinguish shared draws from successful pixel fallback.
extern "C" bool streaming_test_draw_shared(void *ctx) {
  const auto *s = static_cast<const Session *>(static_cast<Host *>(ctx)->extra);
  return s && s->shared;
}
#endif

void draw_close(Host &h) {
  delete static_cast<Session *>(h.extra);
  h.extra = nullptr;
}
} // namespace external
