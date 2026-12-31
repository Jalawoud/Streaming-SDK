// Private software surfaces and media callbacks in the library's SDK worker.
// Preserve the existing media table layout, even for older short v1 tables.
#include "video_wire.h"
#include "planes.h"
#include "repair_worker.h"
#include <memory>
#ifndef STREAMING_MEDIA_HEADLESS
#include <SDL.h>
#ifdef _WIN32
#include "draw_d3d_worker.h"
#elif defined(__APPLE__)
#include "draw_apple_worker.h"
#else
#include "draw_gl_worker.h"
#endif
#endif

namespace external::video {
namespace {
// A pure renderer fills only this process's temporary response storage.
// Neither the metadata pointer nor any window crosses the channel.
struct Pixels {
  size_t input, output;
  uint32_t stride;
  bool present(Worker &w, Reader &in, Bytes &out) const {
    uint64_t id;
    uint32_t overlay;
    StreamingRenderPixelsV1 target{};
    if (!in.read(id) || !in.read(overlay) || overlay > 1 || !in.read(target.frame.base) ||
        ((w.api->capabilities & STREAMING_RENDER_DECODE_OUTPUT) &&
         !in.read(target.frame.decoder_output_us)) || in.left() != input) return false;
    out.assign(output, 0);
    target.rgba = out.data();
    target.bytes = output;
    target.stride = stride;
    const int result = w.api->submit(w.context, in.take(input), input, &target.frame.base, id, overlay);
    if (result == 1) out.clear();
    return result == 0 || result == 1;
  }
};

#ifndef STREAMING_MEDIA_HEADLESS
// Use a private SDL window. A software renderer may draw either through
// SDL_GetWindowSurface or SDL_CreateRenderer. Only RGBA bytes go back.
struct Window {
  SDL_Window *window = nullptr;
  uint32_t width = 0, height = 0;
  bool started = false;

  ~Window() {
    if (window) SDL_DestroyWindow(window);
    if (started) SDL_QuitSubSystem(SDL_INIT_VIDEO);
  }

  bool open(StreamingOpenV1 &info) {
    if (SDL_setenv("SDL_VIDEODRIVER", "dummy", 1) ||
        !SDL_SetHintWithPriority(SDL_HINT_RENDER_DRIVER, "software", SDL_HINT_OVERRIDE) ||
        SDL_InitSubSystem(SDL_INIT_VIDEO) != 0) return false;
    started = true;
    const auto *driver = SDL_GetCurrentVideoDriver();
    if (!driver || strcmp(driver, "dummy")) return false;
    width = info.width;
    height = info.height;
    window = SDL_CreateWindow("streaming", 0, 0, int(width), int(height), SDL_WINDOW_HIDDEN);
    info.window = window;
    return window != nullptr;
  }

  bool present(Worker &w, Reader &in, Bytes &out) {
    uint64_t id;
    uint32_t overlay;
    StreamingRenderFrameV1 frame{};
    if (!in.read(id) || !in.read(overlay) || overlay > 1 || !in.read(frame.base) ||
        ((w.api->capabilities & STREAMING_RENDER_DECODE_OUTPUT) && !in.read(frame.decoder_output_us)) ||
        !in.left()) return false;
    const auto size = in.left();
    const int result = w.api->submit(w.context, in.take(size), size, &frame.base, id, overlay);
    if (result == 1) return true;
    if (result != 0) return false;
    out.resize(drawing::pixels(width, height));
    if (out.empty()) return false;
    if (auto *renderer = SDL_GetRenderer(window)) {
      int rw, rh;
      if (SDL_GetRenderTarget(renderer) || SDL_GetRendererOutputSize(renderer, &rw, &rh) != 0 ||
          rw != int(width) || rh != int(height)) return false;
      return SDL_RenderReadPixels(renderer, nullptr, SDL_PIXELFORMAT_RGBA32, out.data(), rw * 4) == 0;
    }
    auto *surface = SDL_GetWindowSurface(window);
    if (!surface || surface->w != int(width) || surface->h != int(height)) return false;
    if (SDL_LockSurface(surface) != 0) return false;
    const int code = SDL_ConvertPixels(surface->w, surface->h, surface->format->format,
                                        surface->pixels, surface->pitch, SDL_PIXELFORMAT_RGBA32,
                                        out.data(), int(width * 4));
    SDL_UnlockSurface(surface);
    return code == 0;
  }
};

#endif

// A source may return pixels or a view of a texture on the worker's own
// private graphics device. Normalize row orientation before leaving it.
struct Source {
  bool pixels_only = true;
#ifdef STREAMING_MEDIA_HEADLESS
  bool current() const { return true; }
  bool open(StreamingDrawOpenV1 &info) {
    info.device = nullptr;
    info.backend = STREAMING_DRAW_PIXELS;
    return true;
  }
#else
  drawing::Canvas canvas;
#ifndef _WIN32
  bool current() {
    if (!pixels_only) return canvas.current();
    // A previous role from the same package may have left its EGL context
    // current on the dispatcher. A CPU source must not inherit that context.
#ifdef __APPLE__
    return CGLSetCurrentContext(nullptr) == kCGLNoError;
#else
    return eglGetCurrentContext() == EGL_NO_CONTEXT ||
           eglMakeCurrent(eglGetCurrentDisplay(), EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
#endif
  }
#else
  bool current() { return pixels_only || canvas.current(); }
  drawing::d3d::Readback readback;
  ID3D11Device *device = nullptr;
#endif
  bool open(StreamingDrawOpenV1 &info) {
    pixels_only = info.backend == STREAMING_DRAW_PIXELS;
    if (pixels_only) return !info.device && current();
    if (!canvas.open(info, false)) return false;
#ifdef _WIN32
    device = static_cast<ID3D11Device *>(info.device);
#endif
    return true;
  }
#endif
  bool snapshot(StreamingSourceImageV1 &v, uint8_t *dest, size_t bytes) {
    const size_t pitch = size_t(v.width) * 4;
    if (!v.view) {
      if (!source_format(v.format) || v.stride < pitch || v.stride > SIZE_MAX / v.height)
        return false;
      for (size_t y = 0; y < v.height; ++y)
        memcpy(dest + y * pitch, v.pixels + y * v.stride, pitch);
      return true;
    }
#ifdef STREAMING_MEDIA_HEADLESS
    (void)bytes;
    return false;
#elif defined(_WIN32)
    using drawing::d3d::ComPtr;
    auto *view = static_cast<ID3D11ShaderResourceView *>(v.view);
    ComPtr<ID3D11Resource> resource;
    ComPtr<ID3D11Texture2D> texture;
    ComPtr<ID3D11DeviceContext> context;
    view->GetResource(&resource);
    if (!resource || FAILED(resource.As(&texture))) return false;
    D3D11_TEXTURE2D_DESC desc{};
    texture->GetDesc(&desc);
    if (desc.Format == DXGI_FORMAT_R8G8B8A8_UNORM) v.format = STREAMING_SOURCE_RGBA8;
    else if (desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM) v.format = STREAMING_SOURCE_BGRA8;
    else return false;
    device->GetImmediateContext(&context);
    return context && readback.copy(device, context.Get(), texture.Get(), v.width, v.height, dest, bytes);
#else
    (void)bytes;
    const auto name = uintptr_t(v.view);
    if (name > UINT32_MAX || !glIsTexture(GLuint(name))) return false;
    glBindTexture(GL_TEXTURE_2D, GLuint(name));
    GLint width = 0, height = 0;
    glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, GL_TEXTURE_WIDTH, &width);
    glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, GL_TEXTURE_HEIGHT, &height);
    if (width != GLint(v.width) || height != GLint(v.height)) return false;
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    glPixelStorei(GL_PACK_ALIGNMENT, 4);
    glPixelStorei(GL_PACK_ROW_LENGTH, 0);
    glPixelStorei(GL_PACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_PACK_SKIP_ROWS, 0);
    if (canvas.uses_es()) {
      if (!drawing::read_es(GLuint(name), width, height, dest)) return false;
    } else {
      glGetTexImage(GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_BYTE, dest);
    }
    if (glGetError() != GL_NO_ERROR) return false;
    for (size_t y = 0; y < v.height / 2; ++y)
      std::swap_ranges(dest + y * pitch, dest + (y + 1) * pitch, dest + (v.height - 1 - y) * pitch);
    v.format = STREAMING_SOURCE_RGBA8;
    return true;
#endif
  }
  bool read(Worker &w, Reader &in, Bytes &out) {
    uint64_t now;
    if (!in.read(now)) return false;
    const bool cached = in.left() != 0;
    uint64_t id = 0;
    uint32_t width = 0, height = 0, format = 0;
    if (cached && (!in.read(id) || !in.read(width) || !in.read(height) ||
                   !in.read(format) || !source_format(format))) return false;
    if (in.left() || !current()) return false;
    StreamingSourceImageV1 v{};
    v.size = sizeof(v);
    const auto *table = reinterpret_cast<const StreamingSourceMediaV1 *>(w.api);
    const auto result = table->read(w.context, now, &v);
    if (result == 0) return true;
    const auto bytes = drawing::pixels(v.width, v.height);
    if (result != 1 || !bytes || !!v.view == !!v.pixels) return false;
    if (pixels_only && v.view) return false;
    append(out, v.id);
    // Source IDs must change with the pixels. Reusing this confirmed
    // picture avoids a redundant texture readback and full IPC transfer.
    if (cached && id == v.id && width == v.width && height == v.height &&
        (v.view || format == v.format)) return true;
    append(out, v.width);
    append(out, v.height);
    const auto at = out.size();
    out.resize(at + sizeof(v.format) + bytes);
    if (!snapshot(v, out.data() + at + sizeof(v.format), bytes)) return false;
    memcpy(out.data() + at, &v.format, sizeof(v.format));
    return true;
  }
};

bool decode(Worker &w, uint32_t op, Reader &in, Bytes &out) {
  if (w.api->capabilities == STREAMING_DECODE_POLICY) {
    uint32_t offered;
    if (op != ChooseDecoder || !in.read(offered) || in.left() || !valid_offer(offered)) return false;
    const auto *policy = reinterpret_cast<const StreamingDecodePolicyV1 *>(w.api);
    append(out, policy->choose(w.context, offered));
    return true;
  }
  StreamingFrameMeta frame{};
  if (op == Send) {
    uint32_t independent, count, critical;
    if (!in.read(frame) || !in.read(independent) || independent > 1 || !in.read(count) ||
        count > STREAMING_PYRO_MAX_PACKETS || !in.read(critical)) return false;
    std::vector<StreamingPyroPacket> map(count);
    if (!in.read(map.data(), map.size() * sizeof(StreamingPyroPacket)) ||
        !packet_map(map.data(), count, critical, in.left())) return false;
    const auto size = in.left();
    return w.api->send(w.context, in.take(size), size, &frame, independent,
                       map.data(), count, critical) == 0;
  }
  uint32_t size;
  if (op != Receive || !in.read(size) || in.left() || !size || size > LIMIT - sizeof(frame))
    return false;
  out.resize(sizeof(frame) + size);
  const auto code = w.api->receive(w.context, out.data() + sizeof(frame), size, &frame);
  if (!code) out.clear();
  else if (code == 1) memcpy(out.data(), &frame, sizeof(frame));
  else return false;
  return true;
}

bool layer(Worker &w, uint32_t op, Reader &in, Bytes &out) {
  if (op >= 64 || !(callbacks(w.api) & (uint64_t{1} << op))) return false;
  const auto *t = reinterpret_cast<const StreamingVideoLayerV2 *>(w.api);
  switch (op) {
    case GetViewport: {
      StreamingViewportV1 area{};
      if (!in.read(area) || in.left()) return false;
      t->viewport(w.context, &area);
      append(out, area);
      return true;
    }
    case Schedule: {
      StreamingFrameMeta frame;
      uint32_t interval, capacity, times[max_slots]{};
      if (!in.read(frame) || !in.read(interval) || !in.read(capacity) ||
          capacity > max_slots || in.left()) return false;
      const auto n = t->schedule(w.context, &frame, interval, times, capacity);
      if (n < 0 || uint32_t(n) > capacity) return false;
      append(out, times, size_t(n) * sizeof(*times));
      return true;
    }
    case Extra: {
      StreamingFrameMeta frame;
      uint64_t now;
      uint32_t index;
      if (!in.read(frame) || !in.read(now) || !in.read(index) || index >= max_slots || !in.left())
        return false;
      const auto size = in.left();
      const auto *pixels = in.take(size);
      out.assign(pixels, pixels + size);
      const auto result = t->extra(w.context, out.data(), size, &frame, now, index);
      if (!result) {
        out.clear();
        return true;
      }
      if (result != 1) return false;
      planes::compact(pixels, out);
      // A generated duplicate is distinct from the empty declined reply.
      if (out.empty()) out.push_back(duplicate);
      return true;
    }
    case Submitted: {
      uint32_t generated, accepted;
      if (!in.read(generated) || !in.read(accepted) || in.left()) return false;
      t->submitted(w.context, generated, accepted);
      return true;
    }
    case Redraw: {
      uint64_t now;
      if (!in.read(now) || in.left()) return false;
      append(out, t->redraw(w.context, now));
      return true;
    }
    default: return false;
  }
}
} // namespace

uint64_t callbacks(const StreamingMediaV1 *api) {
  const auto caps = api->capabilities;
  if (!strcmp(api->contract, "video-repair/1"))
    return repair::policy(caps) && api->reset && api->size >= sizeof(StreamingRepairMediaV1) &&
        reinterpret_cast<const StreamingRepairMediaV1 *>(api)->repair ? bit(Repair) : 0;
  if (!strcmp(api->contract, "video-decode/1")) {
    if (caps == STREAMING_DECODE_POLICY) {
      if (api->size < sizeof(StreamingDecodePolicyV1) || !planning_only(api) ||
          !reinterpret_cast<const StreamingDecodePolicyV1 *>(api)->choose)
        return 0;
      return bit(ChooseDecoder);
    }
    // No hardware claim may turn software output into a hardware selection.
    if (caps || !api->send || !api->receive || !api->reset) return 0;
    return bit(Send) | bit(Receive);
  }
  if (!strcmp(api->contract, "video-render/1") && (caps & STREAMING_RENDER_RGBA))
    return (!(caps & ~(STREAMING_RENDER_RGBA | STREAMING_RENDER_DECODE_OUTPUT)) && api->submit)
        ? bit(Present) : 0;
#ifndef STREAMING_MEDIA_HEADLESS
  if (!strcmp(api->contract, "video-render/1"))
    return (!(caps & ~STREAMING_RENDER_DECODE_OUTPUT) && api->submit) ? bit(Present) : 0;
#endif
  if (!strcmp(api->contract, "video-source/1"))
    return !caps && api->size >= sizeof(StreamingSourceMediaV1) &&
        reinterpret_cast<const StreamingSourceMediaV1 *>(api)->read ? bit(GetSource) : 0;
  if (!strcmp(api->contract, "video-filter/1")) {
    if (!api->filter) return 0;
    if (!caps) return 1;
    if (caps != STREAMING_ROLE_V2 || api->size < sizeof(StreamingVideoLayerV2)) return 0;
    const auto &t = *reinterpret_cast<const StreamingVideoLayerV2 *>(api);
    const uint64_t mask = 1 | (t.viewport ? bit(GetViewport) : 0) |
        (t.schedule ? bit(Schedule) : 0) | (t.extra ? bit(Extra) : 0) |
        (t.submitted ? bit(Submitted) : 0) | (t.redraw ? bit(Redraw) : 0);
    return layer_mask(mask, caps) ? mask : 0;
  }
  return 0;
}

bool open(Worker &w, StreamingDrawOpenV1 &info) {
  if (!frame_bytes(info.base)) return false;
  if (!strcmp(w.api->contract, "video-render/1") && (w.api->capabilities & STREAMING_RENDER_RGBA)) {
    const auto bytes = drawing::pixels(info.base.width, info.base.height);
    if (!bytes || info.base.window || !(info.base.flags & STREAMING_RENDER_RGBA)) return false;
    auto target = std::make_unique<Pixels>(Pixels{
        frame_bytes(info.base), bytes, info.base.width * 4});
    w.context = w.api->open(&info.base);
    if (w.context) w.extra = target.release();
    return w.context != nullptr;
  }
#ifndef STREAMING_MEDIA_HEADLESS
  if (!strcmp(w.api->contract, "video-render/1")) {
    auto window = std::make_unique<Window>();
    if (!window->open(info.base)) return false;
    w.context = w.api->open(&info.base);
    if (w.context) w.extra = window.release();
  } else
#endif
  if (!strcmp(w.api->contract, "video-source/1")) {
    auto source = std::make_unique<Source>();
    info.base.size = sizeof(info);
    if (!source->open(info)) return false;
    w.context = w.api->open(&info.base);
    if (w.context) w.extra = source.release();
  } else {
    w.context = w.api->open(&info.base);
  }
  return w.context != nullptr;
}

void close(Worker &w) {
  if (!strcmp(w.api->contract, "video-source/1")) {
    std::unique_ptr<Source> source(static_cast<Source *>(w.extra));
    if (source->current()) w.api->close(w.context);
  } else {
    w.api->close(w.context);
    if (!strcmp(w.api->contract, "video-render/1") && (w.api->capabilities & STREAMING_RENDER_RGBA))
      delete static_cast<Pixels *>(w.extra);
#ifndef STREAMING_MEDIA_HEADLESS
    else if (!strcmp(w.api->contract, "video-render/1")) delete static_cast<Window *>(w.extra);
#endif
  }
  w.context = w.extra = nullptr;
}

bool reset(Worker &w) {
  if (!strcmp(w.api->contract, "video-source/1") &&
      !static_cast<Source *>(w.extra)->current()) return false;
  if (w.api->reset) w.api->reset(w.context);
  return true;
}

bool run(Worker &w, uint32_t op, Reader &in, Bytes &out) {
  if (!strcmp(w.api->contract, "video-repair/1") && op == Repair)
    return repair::run(w, in, out);
  if (!strcmp(w.api->contract, "video-decode/1")) return decode(w, op, in, out);
  if (!strcmp(w.api->contract, "video-filter/1")) return layer(w, op, in, out);
  if (!strcmp(w.api->contract, "video-render/1") && op == Present &&
      (w.api->capabilities & STREAMING_RENDER_RGBA))
    return static_cast<Pixels *>(w.extra)->present(w, in, out);
#ifndef STREAMING_MEDIA_HEADLESS
  if (!strcmp(w.api->contract, "video-render/1") && op == Present)
    return static_cast<Window *>(w.extra)->present(w, in, out);
#endif
  if (!strcmp(w.api->contract, "video-source/1") && op == GetSource)
    return static_cast<Source *>(w.extra)->read(w, in, out);
  return false;
}
} // namespace external::video
