// Presenter-side callbacks. Only dedicated surfaces can be shared. Even a
// successful draw can replace only this callback's designated surface.
#include "draw_wire.h"
#include "pixel_surface.h"
#include <algorithm>
#include "../../../modules/client/draw_inputs.h"
#include <cmath>
#include <cstdio>
#include <memory>
#if defined(__APPLE__)
#include "draw_apple_host.h"
#elif defined(_WIN32)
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
  // A single provider can own both callbacks. Never alias retained layer
  // contents with transient picture input/output or the presenter's spare.
  std::unique_ptr<Session> overlay;
  Share current{};
  bool shared = false, sampled = false, direct_reported = false;
  PixelSurface output;
  size_t offered = 0;

  int connect(Host &h, uint32_t width, uint32_t height, uint32_t format,
              const StreamingDrawFrameV1 *frame = nullptr, bool layer = false) {
    if (current.width != width || current.height != height || current.format != format) {
      shared = direct_reported = false;
      current = {h.instance, layer ? ShareLayer : ShareTextures, width, height, format, current.generation + 1, 0, {}};
      if (!current.generation) return -1;
      const int result = presenter.share(h, current, frame);
      shared = result == 1;
      if (result < 0) return -1;
      std::fprintf(stderr, "[draw] %ux%u %s\n", width, height,
                   shared ? (layer ? "shared overlay texture" : "shared GPU textures") : "sharing unavailable, using pixel transfer");
    }
    return shared ? 1 : 0;
  }

  int prepare_layer(Host &h, const StreamingDrawFrameV1 &frame) {
    if (frame.colour != STREAMING_COLOUR_SRGB || !h.next.empty() ||
        !streaming_draw_authorized(h.channel) || !presenter.layer_eligible(frame)) return 0;
    if (!presenter.retire()) return -1;
    return connect(h, frame.width, frame.height, presenter.format(frame), &frame, true);
  }

  int prepare(Host &h, const StreamingDrawFrameV1 &frame) {
#ifdef __APPLE__
    if ((h.callbacks & FilterTarget) && h.next.empty() && streaming_draw_authorized(h.channel))
      return connect(h, frame.width, frame.height, presenter.format(frame), &frame);
#endif
    if (frame.image_count != 1 || !h.next.empty() || !streaming_draw_authorized(h.channel)) return 0;
    const auto &image = *streaming_image(&frame, 0);
    if (image.kind != STREAMING_IMAGE_PICTURE || image.width != frame.width ||
        image.height != frame.height || !presenter.eligible(frame, image)) return 0;
    const auto format = presenter.format(frame);
    if (connect(h, frame.width, frame.height, format, &frame) < 0) return -1;
    return !shared ? 0 : presenter.publish(frame, image) ? 1 : -1;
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

int32_t paint_to(void *ctx, const StreamingDrawFrameV1 *frame, StreamingLayerV1 *layer,
                 StreamingLayerSample *sample) try {
  auto &host = *static_cast<Host *>(ctx);
  auto &base = *static_cast<Session *>(host.extra);
  auto &s = layer && base.overlay ? *base.overlay : base;
  const size_t n = pixels(frame->width, frame->height);
  if (!n || !frame->frame || frame->colour > STREAMING_COLOUR_PQ_BT2020 ||
      frame->image_count > MaxImages || (frame->image_count &&
      (!frame->images || frame->image_size < sizeof(StreamingImageV1)))) return -1;
#ifdef __APPLE__
  StreamingDrawFrameV1 outputOnly;
  if (!layer && streaming_metal_pq() && !(host.callbacks & FilterTarget)) return 0;
  if (!layer && (host.callbacks & FilterTarget)) {
    outputOnly = *frame;
    if (streaming_metal_pq()) outputOnly.colour = STREAMING_COLOUR_PQ_BT2020;
    outputOnly.image_count = 0;
    outputOnly.images = nullptr;
    frame = &outputOnly;
  }
#endif
  auto &in = s.request;
  in.clear();
  const int route = layer ? s.prepare_layer(host, *frame) : s.prepare(host, *frame);
  if (route < 0) return -1;
  uint32_t paintOp = layer ? PaintLayer : PaintEffect;
  const bool shared = route == 1;
#ifdef __APPLE__
  // Keep the ten-bit source for the host shader when the worker declines.
  if (!layer && streaming_metal_pq() && !shared) return 0;
  if (!layer && streaming_metal_vt()) {
    if (!shared || !(host.callbacks & MetalTarget)) return 0;
    if (s.presenter.stage(host) != 1) return -1;
    paintOp = PaintMetal;
  }
#endif
#ifndef _WIN32
  // Only picture-reading layers and the pixel fallback need Vulkan
  // readback. A shared effect has already published its input on the GPU.
  if ((layer || !shared) && !s.presenter.prepare(*frame, layer != nullptr)) return -1;
#endif
  const size_t capacity = layer && !shared ? layer_buffer_size(n) : 0;
  if (capacity > s.offered) {
    // Offer each tier at most once. Keep the old mapping on both sides
    // until an upgrade succeeds, including across a failed allocation.
    s.offered = capacity;
    PixelSurface next;
    const int accepted = offer_pixels(host, next, capacity);
    if (accepted < 0) return -1;
    if (accepted) {
      s.output.swap(next);
      std::fprintf(stderr, "[draw] shared overlay pixel buffer (%zu bytes)\n", s.output.size);
    }
  }
  append(in, Frame{*frame->frame, frame->picture, frame->id, frame->target_us, frame->now_us,
                   frame->epoch, frame->width, frame->height, frame->colour, frame->fresh,
                   frame->image_count, s.presenter.format(*frame), shared ? s.current.generation : 0});
  if (paintOp == PaintMetal) append(in, uint32_t(1));
  if (layer) append(in, *layer);
  for (uint32_t i = 0; i < frame->image_count; ++i)
    if (!pack_image(s, *streaming_image(frame, i), shared && !layer)) return -1;
  auto &out = s.response;
  out.clear();
  const size_t inline_bytes = shared || (layer && n <= s.output.size) ? 0 : n;
  if (!call(ctx, paintOp, in, out, sizeof(int32_t) + (layer ? sizeof(*layer) : 0) + inline_bytes)) return -1;
  Reader reader(out);
  int32_t changed;
  StreamingLayerV1 next{};
  if (!reader.read(changed) || (changed != 0 && changed != 1) ||
      (layer && (!reader.read(next) || !valid(next)))) return -1;
  const auto region = shared ? Region{} :
      updates(frame->width, frame->height, layer, next, changed != 0, frame->fresh != 0);
  const size_t bytes = region.bytes();
  const bool mapped = layer && bytes && bytes <= s.output.size;
  if (reader.left() != (mapped ? 0 : bytes)) return -1;
  if (shared) {
    // A fresh, unchanged layer has no visible pixels. Do not fence a
    // Vulkan sample that the compositor will skip.
    bool borrowed = false;
    if (sample && !(frame->fresh && !changed)) {
      if (!s.presenter.sample(*sample)) return -1;
      if (!s.sampled) std::fprintf(stderr, "[draw] direct shared overlay sampling\n");
      s.sampled = borrowed = true;
    }
#ifndef _WIN32
    else if (layer) {
      const bool visible = next.area[2] > 0 && next.area[3] > 0 && (!frame->fresh || changed);
      borrowed = s.presenter.lend_vulkan(*frame, visible);
      if (borrowed && visible && !s.sampled) {
        std::fprintf(stderr, "[draw] direct Vulkan overlay sampling\n");
        s.sampled = true;
      }
    }
#endif
#ifdef __APPLE__
    if (!streaming_draw_authorized(host.channel)) return -1;
#endif
    if (!borrowed && !s.presenter.consume(*frame, changed != 0)) return -1;
  } else if (bytes) {
    // Only the RGBA texels can change after validation. Layout, length,
    // coordinates and the destination always come from private storage.
    const auto *source = mapped ? s.output.data : reader.take(bytes);
    if (!region.inside(frame->width, frame->height) ||
        !s.presenter.upload(*frame, source, bytes, region)) return -1;
  }
  if (layer) *layer = next;
  return changed;
} catch (...) {
  return -1;
}

int32_t paint(void *ctx, const StreamingDrawFrameV1 *frame, StreamingLayerV1 *layer) {
  return paint_to(ctx, frame, layer, nullptr);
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

#ifdef __APPLE__
extern "C" bool streaming_apple_pair(void *ctx, StreamingEffectFn run, const void *filter) {
  if (!ctx || run != effect || !filter || std::getenv("STREAMING_DISABLE_VT_METAL")) return false;
  auto &host = *static_cast<Host *>(ctx);
  return host.channel == filter && host.next.empty() && (host.callbacks & drawing::MetalTarget) &&
         streaming_draw_authorized(host.channel);
}
extern "C" int streaming_apple_filter_target(const EffectInput *in) {
  if (in->run != effect || !in->context || in->flags) return 0;
  auto &host = *static_cast<Host *>(in->context);
  return (host.callbacks & drawing::FilterTarget) && host.next.empty() &&
         streaming_draw_authorized(host.channel);
}
#endif
#ifndef __APPLE__
extern "C" void streaming_draw_submit_layer(const void *, const uint8_t *, size_t, size_t);

// An already visible layer with no inputs can paint while the effect
// works. Only send fixed metadata. The regular layer pass still validates
// and consumes this frame's response, never a previous frame's image.
extern "C" void streaming_external_begin_layer(const EffectInput *e, const LayerInput *in,
                                               const StreamingDrawFrameV1 *frame,
                                               const StreamingLayerV1 *prior) {
  if (in->run != paint || in->flags || e->run != effect || !frame->frame || !frame->target) return;
  auto &h = *static_cast<Host *>(in->context);
  const auto &other = *static_cast<Host *>(e->context);
  const size_t n = drawing::pixels(frame->width, frame->height);
  if (!n || !h.next.empty() || !other.next.empty() || h.channel == other.channel ||
      (h.callbacks & drawing::Effect)) return;
  auto &s = *static_cast<Session *>(h.extra);
  const uint32_t format = s.presenter.format(*frame);
  if (s.shared) {
    if (s.current.width != frame->width || s.current.height != frame->height ||
        s.current.format != format || !streaming_draw_authorized(h.channel) ||
        !s.presenter.retire(false)) return;
  } else if (streaming_draw_authorized(h.channel) || layer_buffer_size(n) > s.offered) return;
  struct Packet {
    uint32_t instance, op;
    drawing::Frame meta;
    StreamingLayerV1 layer;
  };
  static_assert(sizeof(Packet) == 176);
  const Packet request{h.instance, drawing::PaintLayer,
      {*frame->frame, frame->picture, frame->id, frame->target_us, frame->now_us, frame->epoch,
       frame->width, frame->height, STREAMING_COLOUR_SRGB, 0, 0, format, s.shared ? s.current.generation : 0},
      *prior};
  streaming_draw_submit_layer(h.channel, reinterpret_cast<const uint8_t *>(&request),
                              sizeof(request), sizeof(int32_t) + sizeof(*prior) +
                              (s.shared || n <= s.output.size ? 0 : n));
}

// Only the trusted proxy can lend its own layer. Direct callbacks retain
// the ordinary ABI and cannot supply or even see a sample/finish pointer.
extern "C" int32_t streaming_external_present_layer(const LayerInput *in, const StreamingDrawFrameV1 *frame,
                                                     StreamingLayerV1 *layer, StreamingLayerSample *sample) {
  if (in->run != paint) return in->run(in->context, frame, layer);
  return paint_to(in->context, frame, layer, sample);
}

#ifndef _WIN32
// Warm only the selected local proxy. There is no frame, plugin callback
// or borrowed SDL surface here. The first draw still checks eligibility,
// the actual extent and the live grant before publishing any pixels.
extern "C" void streaming_external_prepare_gl(void *ctx, StreamingEffectFn picture, StreamingLayerFn layer,
                                              unsigned width, unsigned height) try {
  if (!ctx || !drawing::pixels(width, height) ||
      !((picture == effect && !layer) || (layer == paint && !picture))) return;
  auto &host = *static_cast<Host *>(ctx);
  if (!host.next.empty() || !streaming_draw_authorized(host.channel) ||
      (picture && (host.capabilities & STREAMING_DRAW_PREVIOUS))) return;
  auto &base = *static_cast<Session *>(host.extra);
  auto &s = layer && base.overlay ? *base.overlay : base;
  if (!s.presenter.desktop() || s.current.generation) return;
  // The normal compositor saves the texture binding around a frame. This
  // setup runs before it, while SDL still owns the context state.
  struct Binding {
    GLint texture;
    Binding() { glGetIntegerv(GL_TEXTURE_BINDING_2D, &texture); }
    ~Binding() { glBindTexture(GL_TEXTURE_2D, texture); }
  } restore;
  s.connect(host, width, height, 0, nullptr, layer != nullptr);
} catch (...) {
  // Optional preparation. Never expose a partially created pair.
}

extern "C" int streaming_external_gl_surfaces(const EffectInput *in, unsigned w, unsigned h,
                                             unsigned *names) try {
  if (in->run != effect || !drawing::pixels(w, h)) return 0;
  auto &host = *static_cast<Host *>(in->context);
  auto &s = *static_cast<Session *>(host.extra);
  if (!host.next.empty() || !streaming_draw_authorized(host.channel) ||
      !s.presenter.desktop() || s.connect(host, w, h, 0) != 1) return 0;
  if (!s.direct_reported) std::fprintf(stderr, "[draw] direct GL capture and composite\n");
  s.direct_reported = true;
  s.presenter.surfaces(names);
  return 1;
} catch (...) {
  return 0;
}
#endif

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
#ifdef __APPLE__
  if (callbacks & MetalTarget) {
    if (!(callbacks & FilterTarget)) return false;
    callbacks &= ~MetalTarget;
  }
  if (callbacks & FilterTarget) {
    if (capabilities || !(callbacks & Effect)) return false;
    callbacks &= ~FilterTarget;
  }
#endif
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
  if ((h.callbacks & Layer) && (h.callbacks & Effect)) {
    s->overlay = std::make_unique<Session>();
    if (!s->overlay->presenter.open(h, info)) return false;
  }
#ifdef _WIN32
  std::fprintf(stderr, "[draw] isolated callback rendering on private D3D11 device\n");
#elif defined(__APPLE__)
  std::fprintf(stderr, "[draw] isolated callback rendering on private CGL context\n");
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
extern "C" bool streaming_test_draw_transfer(void *ctx, bool shared, bool mapped_layer) {
  const auto *s = static_cast<const Session *>(static_cast<Host *>(ctx)->extra);
  if (!s || s->shared != shared) return false;
  // A visible repaint has pixels. A short reply and an accepted mapping
  // prove they crossed the fallback boundary outside the command pipe.
  return !mapped_layer || (!shared && s->output.size &&
      s->response.size() == sizeof(int32_t) + sizeof(StreamingLayerV1));
}
#endif

void draw_close(Host &h) {
  delete static_cast<Session *>(h.extra);
  h.extra = nullptr;
}
} // namespace external
