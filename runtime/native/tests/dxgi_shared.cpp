// Standalone Windows SDK control. Two independent D3D11 devices exercise
// the production importer and presenter. Only the descriptor transport is
// local to this test. No external packages or user profile are involved.
#include "../../../modules/client/draw_inputs.h"
#include "../external/draw_d3d_host.h"
#include "../external/draw_d3d_worker.h"
#include <cstdio>

using namespace external;
using namespace external::drawing;
using d3d::ComPtr;
#define CHECK(x) do { if (!(x)) { std::fprintf(stderr, "%s failed on line %d\n", #x, __LINE__); return 1; } } while (0)

namespace external {
extern "C" int streaming_draw_share(const void *channel, const uint8_t *packet, uintptr_t input, uintptr_t output) {
  auto &canvas = *static_cast<Canvas *>(const_cast<void *>(channel));
  Share offer{};
  memcpy(&offer, packet, sizeof(offer));
  if ((input == UINTPTR_MAX) != (offer.op == ShareLayer)) return -1;
  for (uintptr_t value : {input, output}) {
    if (value == UINTPTR_MAX) continue;
    HANDLE handle = nullptr;
    if (!DuplicateHandle(GetCurrentProcess(), HANDLE(value), GetCurrentProcess(), &handle, 0, FALSE,
                         DUPLICATE_SAME_ACCESS)) return -1;
    uint64_t id = uintptr_t(handle);
    if (!write_all(&id, sizeof(id))) {
      CloseHandle(handle);
      return -1;
    }
  }
  return canvas.share(offer);
}
}

int main() {
  int pipes[2];
  CHECK(_pipe(pipes, 4096, _O_BINARY | _O_NOINHERIT) == 0);
  wire::input = pipes[0];
  wire::output = pipes[1];
  ComPtr<ID3D11Device> device;
  ComPtr<ID3D11DeviceContext> context;
  CHECK(SUCCEEDED(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
           D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, &context)));
  StreamingDrawOpenV1 open{};
  open.base.flags = STREAMING_DRAW_ACCELERATED;
  Canvas worker;
  CHECK(worker.open(open, true) && (open.base.flags & STREAMING_DRAW_ACCELERATED));
  CHECK(open.device != device.Get());
  Host host;
  host.channel = &worker;
  open.device = device.Get();
  Presenter overlay, effect;
  CHECK(overlay.open(host, open) && effect.open(host, open));

  d3d::Readback verify;
  const auto format = DXGI_FORMAT_R8G8B8A8_UNORM;
  uint32_t generation = 0;
  for (UINT side : {256u, 512u, 256u}) {
    Share s{1, ShareLayer, side, side, format, ++generation, 0, {}};
    StreamingDrawFrameV1 frame{};
    frame.width = frame.height = side;
    CHECK(overlay.share(host, s, &frame) == 1);
    s.op = ShareTextures;
    CHECK(effect.share(host, s, nullptr) == 1);
    auto desc = d3d::descriptor(side, side, format, D3D11_BIND_RENDER_TARGET);
    ComPtr<ID3D11Texture2D> back;
    ComPtr<ID3D11RenderTargetView> target;
    CHECK(SUCCEEDED(device->CreateTexture2D(&desc, nullptr, &back)));
    CHECK(SUCCEEDED(device->CreateRenderTargetView(back.Get(), nullptr, &target)));
    std::vector<uint32_t> pixels(side * side);
    auto check = [&](ID3D11Texture2D *texture, uint32_t expected) {
      if (!verify.copy(device.Get(), context.Get(), texture, side, side,
                       reinterpret_cast<uint8_t *>(pixels.data()), pixels.size() * 4)) return false;
      for (auto pixel : pixels) if (pixel != expected) return false;
      return true;
    };
    Frame request{};
    request.width = request.height = side;
    request.format = format;
    request.generation = generation - 1;
    CHECK(!worker.acquire_layer(request));
    request.generation = generation;
    for (int i = 0; i < 240; ++i) {
      const float picture[4] = {float(i % 2), 0, 1, 1};
      context->ClearRenderTargetView(target.Get(), picture);
      StreamingImageV1 src{};
      src.texture = back.Get();
      CHECK(effect.publish(frame, src));
      StreamingImageV1 in{};
      CHECK(worker.acquire(request, in) && worker.begin(frame, false, format, true));
      auto *ctx = static_cast<ID3D11DeviceContext *>(frame.context);
      ComPtr<ID3D11Resource> output;
      static_cast<ID3D11RenderTargetView *>(frame.target)->GetResource(&output);
      ctx->OMSetRenderTargets(0, nullptr, nullptr);
      ctx->CopyResource(output.Get(), static_cast<ID3D11Texture2D *>(in.texture));
      CHECK(worker.complete(false, 1));
      const float blank[4] = {};
      context->ClearRenderTargetView(target.Get(), blank);
      frame.context = context.Get();
      frame.target = target.Get();
      CHECK(effect.consume(frame, true));
      CHECK(check(back.Get(), i % 2 ? 0xffff00ffu : 0xffff0000u));

      frame.fresh = i == 0;
      CHECK(worker.acquire_layer(request) && worker.begin(frame, true, format, true));
      const bool repaint = i % 3 == 0;
      if (repaint) {
        const float ink[4] = {float(i / 3 % 2), 1, 0, 1};
        static_cast<ID3D11DeviceContext *>(frame.context)->ClearRenderTargetView(
            static_cast<ID3D11RenderTargetView *>(frame.target), ink);
      }
      CHECK(worker.complete(true, repaint));
      worker.contents.painted(true, frame.fresh, repaint);
      StreamingLayerSample sample{};
      CHECK(overlay.sample(sample));
      ComPtr<ID3D11Resource> surface;
      static_cast<ID3D11ShaderResourceView *>(sample.view)->GetResource(&surface);
      ComPtr<ID3D11Texture2D> texture;
      CHECK(SUCCEEDED(surface.As(&texture)));
      CHECK(check(texture.Get(), i / 3 % 2 ? 0xff00ffffu : 0xff00ff00u));
      CHECK(streaming_sample_done(&sample) && !sample.view && !sample.finish);
    }
    // A hidden layer declines the empty canvas. Release key 2 even
    // when no view is sampled. On re-open no old ink may reappear.
    for (int i = 0; i < 4; ++i) {
      frame.fresh = 1;
      CHECK(worker.contents.clear(true, false, true) == (i == 0));
      CHECK(worker.acquire_layer(request) && worker.begin(frame, true, format, true));
      CHECK(worker.complete(true, 0));
      worker.contents.painted(true, true, 0);
      frame.context = context.Get();
      frame.target = target.Get();
      if (i < 3) {
        CHECK(overlay.consume(frame, false));
      } else {
        StreamingLayerSample sample{};
        CHECK(overlay.sample(sample));
        ComPtr<ID3D11Resource> surface;
        static_cast<ID3D11ShaderResourceView *>(sample.view)->GetResource(&surface);
        ComPtr<ID3D11Texture2D> texture;
        CHECK(SUCCEEDED(surface.As(&texture)) && check(texture.Get(), 0));
        CHECK(streaming_sample_done(&sample));
      }
    }
    CHECK(worker.contents.clear(true, true, true));
    CHECK(worker.contents.clear(false, false, true));
    std::printf("D3D11 NT handles %ux%u: 240 effects, 80 repaints, 160 retained layers verified\n", side, side);
  }
  _close(wire::input);
  _close(wire::output);
}
