// No package code runs in this test process. These two tables belong to
// the viewer's IPC adapters. Their shared DLL executes in an AppContainer.
#include "../external/draw_d3d.h"
#include "../external/period_timer.h"
#include "../../../modules/client/draw_inputs.h"
#include <memory>
#include <cstdlib>
#include <cstdio>
#include <algorithm>
#include <chrono>

extern "C" void *streaming_external_open(void *, const StreamingOpenV1 *);

extern "C" bool streaming_test_draw_transfer(void *, bool shared, bool mapped_layer);
extern "C" void *streaming_test_compositor_open();
extern "C" void streaming_test_compositor_close(void *);
extern "C" int streaming_test_compositor_draw(void *, ID3D11Device *, ID3D11DeviceContext *,
                                              ID3D11Texture2D *, ID3D11RenderTargetView *,
                                              StreamingDrawFrameV1 *, DrawInputs *);

namespace {
using namespace external::drawing;
using d3d::ComPtr;

using external::PeriodTimer;

struct Instance {
  const StreamingMediaV1 *api;
  void *ctx;
  ~Instance() { if (ctx) api->close(ctx); }
};

struct Screen {
  ComPtr<ID3D11Device> device;
  ComPtr<ID3D11DeviceContext> context;
  ComPtr<ID3D11Texture2D> texture;
  ComPtr<ID3D11RenderTargetView> view;
  d3d::Readback readback;
  UINT width, height;
  std::vector<uint32_t> pixels;
  ComPtr<ID3D11Query> done;

  bool synchronize() {
    context->End(done.Get());
    context->Flush();
    auto end = GetTickCount64() + 2000;
    HRESULT hr;
    while ((hr = context->GetData(done.Get(), nullptr, 0, D3D11_ASYNC_GETDATA_DONOTFLUSH)) == S_FALSE) {
      if (GetTickCount64() >= end) return false;
      SwitchToThread();
    }
    return hr == S_OK;
  }

  bool open(bool hardware, UINT W, UINT H) {
    width = W;
    height = H;
    pixels.resize(W*H);
    D3D11_QUERY_DESC query{D3D11_QUERY_EVENT, 0};
    auto d = d3d::descriptor(W, H, DXGI_FORMAT_R8G8B8A8_UNORM, D3D11_BIND_RENDER_TARGET);
    return SUCCEEDED(D3D11CreateDevice(nullptr, hardware ? D3D_DRIVER_TYPE_HARDWARE : D3D_DRIVER_TYPE_WARP, nullptr, 0, nullptr, 0,
                                      D3D11_SDK_VERSION, &device, nullptr, &context)) &&
           (!hardware || SUCCEEDED(device->CreateQuery(&query, &done))) &&
           SUCCEEDED(device->CreateTexture2D(&d, nullptr, &texture)) &&
           SUCCEEDED(device->CreateRenderTargetView(texture.Get(), nullptr, &view));
  }

  bool read() {
    return readback.copy(device.Get(), context.Get(), texture.Get(), width, height,
                         reinterpret_cast<uint8_t *>(pixels.data()), pixels.size() * 4);
  }
};
} // namespace

// mode: 0 = picture effect, 1 = controller menu, 2 = graph overlay, 3 = shared hardware effect,
// 4 = shared hardware effect and overlay. Passing the Graphs callbacks
// exercises the complete compositor, including the unshared WARP path.
// On failure report the exact check instead of accepting a successful open.
extern "C" int streaming_test_external_draw(unsigned mode, const StreamingMediaV1 *draw, void *draw_channel,
                                     const StreamingMediaV1 *aux, void *aux_channel,
                                     const StreamingMediaV1 *panel, void *panel_channel,
                                     const StreamingMediaV1 *keyboard, void *keyboard_channel) try {
  Screen screen;
  const bool combo = panel && keyboard;
  const bool shared_layer = mode == 4;
  const bool shared = mode == 3 || shared_layer;
  const bool paced = shared && combo;
  if (shared_layer && !combo) return __LINE__;
  if (shared) mode = 0;
  const UINT W = shared || combo ? 3840 : 960, H = shared || combo ? 2160 : 540;
  const UINT SW = shared || combo ? 2560 : W / 2, SH = shared || combo ? 1440 : H / 2;
  if (!screen.open(shared, W, H)) return __LINE__;
  const StreamingSettingV1 settings[] = {{"enabled", "true"}, {"upscaler", "FSR1"},
      {"chips", "true"}, {"incoming_frametime", "true"}, {"position", "Right"},
      {"shortcut", "Start+Select+L1+R1"}, {nullptr, nullptr}};
  StreamingDrawOpenV1 open{};
  open.base.size = sizeof(open);
  open.base.settings = settings;
  open.base.width = SW;
  open.base.height = SH;
  open.base.fps = shared ? 120 : 60;
  open.base.format = 1;
  open.device = screen.device.Get();
  open.backend = STREAMING_DRAW_D3D11;
  Instance picture{draw, streaming_external_open(draw_channel, &open.base)};
  if (!picture.ctx || draw->size < sizeof(StreamingDrawMediaV1)) return __LINE__;
  auto *api = reinterpret_cast<const StreamingDrawMediaV1 *>(draw);
  Instance overlay{panel, combo ? streaming_external_open(panel_channel, &open.base) : nullptr};
  open.base.size = sizeof(open.base);
  open.base.settings = nullptr;
  Instance input{keyboard, combo ? streaming_external_open(keyboard_channel, &open.base) : nullptr};
  Instance other{aux, streaming_external_open(aux_channel, &open.base)};
  if (!other.ctx) return __LINE__;

  StreamingFrameMeta meta{};
  StreamingDrawFrameV1 frame{};
  frame.size = sizeof(frame);
  frame.width = W;
  frame.height = H;
  frame.frame = &meta;
  frame.context = screen.context.Get();
  frame.target = screen.view.Get();
  frame.picture = {{0, 0, 1, 1}, {0, 0, 1, 1}};
  auto advance = [&]() {
    ++frame.id;
    frame.now_us = 1000000 * frame.id / open.base.fps;
    meta.tags[0] = uint32_t(frame.id);
    meta.tags[1] = meta.tags[0] * (90000 / open.base.fps);
    meta.tags[2] = 1;
    meta.decode_submit_us = frame.now_us;
  };

  if (!mode) {
    if (!api->effect || !aux->filter) return __LINE__;
    // Exercise both crossings: a green input picture has to be replaced
    // with a two-tone image from the planar filter in the same worker.
    const float green[4] = {0, 1, 0, 1};
    screen.context->ClearRenderTargetView(screen.view.Get(), green);
    StreamingImageV1 image{};
    image.width = W;
    image.height = H;
    image.texture = screen.texture.Get();
    frame.images = &image;
    frame.image_count = 1;
    frame.image_size = sizeof(image);
    using Clock = std::chrono::steady_clock;
    std::vector<uint8_t> patterns[2];
    for (unsigned phase = 0; phase < 2; ++phase) {
      patterns[phase].resize(SW * SH * 3 / 2, 128);
      for (UINT i = 0; i < SW * SH; ++i)
        patterns[phase][i] = ((i % SW < SW / 2) != bool(phase)) ? 60 : 191;
    }
    std::unique_ptr<void, decltype(&streaming_test_compositor_close)> stage(
        combo ? streaming_test_compositor_open() : nullptr, streaming_test_compositor_close);
    LayerInput layer{};
    DrawInputs draws{};
    const auto *keys = reinterpret_cast<const StreamingMapperV1 *>(keyboard);
    auto toggle = [&]() {
      StreamingFocusedEventV1 key{};
      key.base.width = W;
      key.base.height = H;
      key.base.flags = STREAMING_INPUT_WATCH;
      key.base.modifiers = 7;
      key.base.code = 22;
      StreamingInputReportV1 reports[16]{};
      for (unsigned kind : {STREAMING_KEY_DOWN, STREAMING_KEY_UP}) {
        key.base.kind = kind;
        if (keys->map(input.ctx, &key, reports, 16) == -1) return false;
      }
      return true;
    };
    if (combo) {
      if (!stage || !overlay.ctx || !input.ctx || panel->size < sizeof(StreamingDrawMediaV1) ||
          keyboard->size < sizeof(StreamingMapperV1)) return __LINE__;
      layer.context = overlay.ctx;
      layer.run = reinterpret_cast<const StreamingDrawMediaV1 *>(panel)->layer;
      layer.id = panel->id;
      layer.flags = panel->capabilities & STREAMING_DRAW_PICTURE;
      draws.effect.context = picture.ctx;
      draws.effect.run = api->effect;
      draws.effect.id = draw->id;
      draws.effect.flags = draw->capabilities;
      draws.layer = &layer;
      draws.layers = 1;
      if (!keys->map || !layer.run) return __LINE__;
    }
    std::vector<uint32_t> unmasked;
    Clock::time_point warm_until;
    std::vector<double> times;
    times.reserve(7200);
    Clock::time_point origin, last;
    PeriodTimer cadence;
    unsigned missed = 0, repaints = 0;
    const unsigned frames = shared ? 7211 : 2;
    // One extra frame after timing proves the overlay withdraws cleanly.
    // Its asynchronous close may take several callbacks.
    unsigned next = 0;
    auto close_until = Clock::time_point{};
    while (next < frames + unsigned(combo)) {
      const unsigned pass = next;
      const bool closing = pass == frames;
      if (closing && close_until == Clock::time_point{}) {
        if (!toggle()) return __LINE__;
        close_until = Clock::now() + std::chrono::seconds(5);
      }
      advance();
      image.id = frame.id;
      // Render exactly the closing pattern before showing Graphs. Only
      // the two untimed controls have identical inputs and no overlay.
      const bool baseline = combo && unmasked.empty();
      auto &yuv = patterns[(baseline ? frames : pass) % 2];
      auto due = [&](unsigned i) { return origin + std::chrono::nanoseconds(i * 1000000000ull / 120); };
      if (paced && pass == 10) origin = Clock::now();
      if (paced && pass > 10 && !closing && !cadence.wait(due(pass - 10))) return __LINE__;
      const auto start = Clock::now();
      if (aux->filter(other.ctx, yuv.data(), yuv.size(), &meta)) return __LINE__;
      screen.context->ClearRenderTargetView(screen.view.Get(), green);
      if (combo) {
        if (!streaming_test_compositor_draw(stage.get(), screen.device.Get(), screen.context.Get(),
                 screen.texture.Get(), screen.view.Get(), &frame, &draws) || draws.effect.result != 1 ||
            layer.result < 0 || !streaming_test_draw_transfer(overlay.ctx, shared_layer,
                !shared_layer && layer.result == 1 && layer.area[2] > 0 && layer.area[3] > 0)) return __LINE__;
      } else if (api->effect(picture.ctx, &frame) != 1) return __LINE__;
      if (!streaming_test_draw_transfer(picture.ctx, shared, false) || (shared && !screen.synchronize())) return __LINE__;
      const bool visible = layer.area[2] > 0 && layer.area[3] > 0;
      if (baseline) {
        if (visible || !screen.read() || !toggle()) return __LINE__;
        unmasked = screen.pixels;
        warm_until = Clock::now() + std::chrono::seconds(5);
        continue;
      }
      if (combo && visible == closing) {
        if (!closing && pass) return __LINE__;
        if (Clock::now() >= (closing ? close_until : warm_until)) return __LINE__;
        Sleep(5);
        continue;
      }
      ++next;
      if (pass >= 10 && pass + 1 < frames) {
        auto completed = Clock::now();
        times.push_back(std::chrono::duration<double>(completed - start).count());
        if (combo) {
          last = completed;
          missed += completed > due(pass - 9);
          repaints += layer.result == 1;
        }
      }
      if (pass >= 2 && pass + 1 < frames) continue;
      if (!screen.read()) return __LINE__;
      if (combo) {
        unsigned different = 0;
        const auto plain = screen.pixels[H / 2 * W + W * 5 / 8];
        for (UINT y = 0; y < H; ++y)
          for (UINT x = W * 3 / 4; x < W; ++x)
            different += std::abs(int(screen.pixels[y * W + x] & 255) - int(plain & 255)) > 12;
        std::fprintf(stderr, "D3D11 Graphs %s: %u contrasting pixels, shared=%d\n",
                     closing ? "hidden" : "visible", different, int(shared_layer));
        if (closing) {
          if (unmasked != screen.pixels) return __LINE__;
          std::fprintf(stderr, "D3D11 restored all %zu pixels after closing Graphs\n", unmasked.size());
        } else if (different < 10000) return __LINE__;
      }
      auto left = screen.pixels[H / 2 * W + W / 4], right = screen.pixels[H / 2 * W + W * 5 / 8];
      std::fprintf(stderr, "D3D11 scaler %u: left=%08x right=%08x\n", pass, left, right);
      for (unsigned shift : {0u, 8u, 16u}) {
        unsigned dark = ((pass % 2 ? right : left) >> shift) & 255;
        unsigned bright = ((pass % 2 ? left : right) >> shift) & 255;
        if (dark < 40 || dark > 65 || bright < 190 || bright > 220) return __LINE__;
      }
    }
    if (paced) {
      std::fprintf(stderr, "D3D11 composite at 120 Hz: %zu frames, %u repaints, %u late completions\n",
                   times.size(), repaints, missed);
      std::fprintf(stderr, "Paced D3D11 throughput %.4f FPS\n",
                   times.size() / std::chrono::duration<double>(last - origin).count());
      if (times.size() != 7200 || repaints < 240) return __LINE__;
    }
    if (!times.empty()) {
      double total = 0;
      unsigned late = 0;
      for (auto t : times) { total += t; late += t > 1. / 120; }
      std::sort(times.begin(), times.end());
      std::fprintf(stderr, "D3D11 1440p to 4K: %zu samples, %.2f service FPS, p99 %.3f ms, %u over budget\n",
                   times.size(), times.size() / total, 1000 * times[times.size() * 99 / 100 - 1], late);
      if (std::getenv("BENCH_REQUIRE_120") && (!combo || missed)) return __LINE__;
    }
    return 0;
  }

  if (!api->layer || aux->size < sizeof(StreamingMapperV1)) return __LINE__;
  auto *keys = reinterpret_cast<const StreamingMapperV1 *>(aux);
  if (!keys->map) return __LINE__;
  StreamingLayerV1 layer{};
  layer.size = sizeof(layer);
  frame.fresh = 1;
  advance();
  if (api->layer(picture.ctx, &frame, &layer) != 0 || layer.area[2] > 0) return __LINE__;
  for (bool show : {true, false}) {
    StreamingFocusedEventV1 key{};
    key.base.width = W;
    key.base.height = H;
    key.base.flags = STREAMING_INPUT_WATCH;
    key.base.modifiers = 7; // Ctrl+Alt+Shift
    key.base.code = mode == 1 ? 18 : 22; // SDL O, S
    StreamingInputReportV1 reports[16]{};
    for (unsigned kind : {STREAMING_KEY_DOWN, STREAMING_KEY_UP}) {
      key.base.kind = kind;
      if (keys->map(other.ctx, &key, reports, 16) == -1) return __LINE__;
    }
    auto deadline = GetTickCount64() + 5000;
    for (;;) {
      advance();
      const int result = api->layer(picture.ctx, &frame, &layer);
      if (result < 0) return __LINE__;
      if (!show && layer.area[2] == 0) break;
      if (show && result == 1 && layer.area[2] > 0) {
        if (!screen.read()) return __LINE__;
        unsigned opaque = 0, bright = 0;
        for (uint32_t pixel : screen.pixels) {
          opaque += (pixel >> 24) != 0;
          bright += (pixel & 255) > 120 && ((pixel >> 16) & 255) > 120;
        }
        std::fprintf(stderr, "WARP %s: %u nontransparent, %u bright pixels\n",
                     mode == 1 ? "menu" : "graphs", opaque, bright);
        if (opaque < 10000 || bright < 100) return __LINE__;
        if (mode == 1 && !(layer.flags & STREAMING_LAYER_FOCUS)) return __LINE__;
        frame.fresh = 0;
        break;
      }
      if (GetTickCount64() > deadline) return __LINE__;
      Sleep(20);
    }
  }
  return 0;
} catch (...) {
  return __LINE__;
}

// The Rust test drives the ordinary controller and menu routes between
// frames. Keep the WARP render target and its device alive until all
// proxies using that device have closed. No plugin DLL is loaded here.
extern "C" void *streaming_test_panel_open(void **device) try {
  auto screen = std::make_unique<Screen>();
  if (!screen->open(false, 960, 540)) return nullptr;
  *device = screen->device.Get();
  return screen.release();
} catch (...) {
  return nullptr;
}

extern "C" void streaming_test_panel_close(void *screen) {
  delete static_cast<Screen *>(screen);
}

extern "C" int streaming_test_panel_read(void *opaque, void *owner, StreamingLayerFn layer,
                                         uint32_t id, uint32_t *pixels, size_t count) try {
  auto &screen = *static_cast<Screen *>(opaque);
  if (screen.pixels.size() != count) return -1;
  StreamingFrameMeta meta{};
  meta.tags[0] = id;
  meta.tags[1] = id * 1500;
  meta.tags[2] = 1;
  StreamingDrawFrameV1 frame{};
  frame.size = sizeof(frame);
  frame.width = screen.width;
  frame.height = screen.height;
  frame.context = screen.context.Get();
  frame.target = screen.view.Get();
  frame.id = id;
  frame.now_us = 1000000ULL * id / 60;
  frame.frame = &meta;
  frame.fresh = 1;
  frame.picture = {{0, 0, 1, 1}, {0, 0, 1, 1}};
  StreamingLayerV1 info{};
  info.size = sizeof(info);
  const auto result = layer(owner, &frame, &info);
  if (result < 0) return -1;
  if (info.area[2] == 0) return 0;
  if (!(info.flags & STREAMING_LAYER_FOCUS) || !screen.read()) return -1;
  if (std::count_if(screen.pixels.begin(), screen.pixels.end(),
                    [](uint32_t p) { return (p >> 24) != 0; }) < 10000) return -1;
  std::copy(screen.pixels.begin(), screen.pixels.end(), pixels);
  return 1;
} catch (...) {
  return -1;
}
