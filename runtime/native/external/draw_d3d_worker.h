#pragma once
#include "draw_shared_d3d.h"
#include "platform.h"

namespace external::drawing {
// Only approved workers try hardware. The private device never receives
// the viewer's swap chain or its original textures.
class Canvas {
  d3d::ComPtr<ID3D11Device> device;
  d3d::ComPtr<ID3D11DeviceContext> context;
  d3d::Readback readback;
  d3d::Pair pair;
  Share spec{};
  bool accelerated = false;
  d3d::ComPtr<ID3D11ShaderResourceView> input;
  d3d::ComPtr<ID3D11RenderTargetView> output;
  struct Input {
    d3d::ComPtr<ID3D11Texture2D> texture;
    d3d::ComPtr<ID3D11ShaderResourceView> view;
  } images[MaxImages];
  struct Output {
    d3d::ComPtr<ID3D11Texture2D> texture;
    d3d::ComPtr<ID3D11RenderTargetView> target;
  } effect, overlay;
 public:
  bool open(StreamingDrawOpenV1 &info, bool /*fullPicture*/) {
    if (info.base.flags & STREAMING_DRAW_ACCELERATED) {
      accelerated = SUCCEEDED(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr,
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0,
                        D3D11_SDK_VERSION, &device, nullptr, &context));
      if (!accelerated) info.base.flags &= ~STREAMING_DRAW_ACCELERATED;
    }
    if (!accelerated && FAILED(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_WARP, nullptr,
                                 D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0,
                                 D3D11_SDK_VERSION, &device, nullptr, &context))) return false;
    info.device = device.Get();
    info.backend = STREAMING_DRAW_D3D11;
    return true;
  }
  bool current() const { return device && SUCCEEDED(device->GetDeviceRemovedReason()); }

  bool share(const Share &s) {
    uint64_t ids[2];
    if (!read_exact(ids, sizeof(ids))) return false;
    d3d::Handle a, b;
    a.value = reinterpret_cast<HANDLE>(uintptr_t(ids[0]));
    b.value = reinterpret_cast<HANDLE>(uintptr_t(ids[1]));
    d3d::ComPtr<ID3D11Device1> dev;
    uint8_t luid[16]{};
    input.Reset();
    output.Reset();
    pair = {};
    spec = {};
    if (!accelerated || !d3d::packed(s.format) || !d3d::adapter_id(device.Get(), luid) ||
        memcmp(s.device, luid, sizeof(luid)) || FAILED(device.As(&dev)) ||
        !pair.input.open(dev.Get(), s, a.value) || !pair.output.open(dev.Get(), s, b.value) ||
        FAILED(device->CreateShaderResourceView(pair.input.texture.Get(), nullptr, &input)) ||
        FAILED(device->CreateRenderTargetView(pair.output.texture.Get(), nullptr, &output))) return false;
    spec = s;
    return true;
  }
  bool acquire(const Frame &req, StreamingImageV1 &view) {
    if (req.generation != spec.generation || req.width != spec.width ||
        req.height != spec.height || req.format != spec.format || !pair.acquire(1)) return false;
    view.texture = pair.input.texture.Get();
    view.view = input.Get();
    return true;
  }
  bool complete() {
    context->ClearState();
    return pair.release(2) && current();
  }
  bool image(size_t i, StreamingImageV1 &img, const uint8_t *data, size_t bytes, uint32_t format) {
    if (i >= MaxImages || !data || !bytes || bytes != pixels(img.width, img.height) ||
        !d3d::packed(format)) return false;
    auto &slot = images[i];
    context->ClearState();
    if (!slot.view || !d3d::matches(slot.texture.Get(), img.width, img.height, DXGI_FORMAT(format))) {
      auto d = d3d::descriptor(img.width, img.height, DXGI_FORMAT(format), D3D11_BIND_SHADER_RESOURCE);
      slot.view.Reset();
      if (FAILED(device->CreateTexture2D(&d, nullptr, &slot.texture)) ||
          FAILED(device->CreateShaderResourceView(slot.texture.Get(), nullptr, &slot.view))) return false;
    }
    context->UpdateSubresource(slot.texture.Get(), 0, nullptr, data, img.width * 4, 0);
    img.texture = slot.texture.Get();
    img.view = slot.view.Get();
    return true;
  }

  bool begin(StreamingDrawFrameV1 &frame, bool layer, uint32_t format, bool shared = false) {
    if (!d3d::packed(format) || !pixels(frame.width, frame.height)) return false;
    auto &out = layer ? overlay : effect;
    context->ClearState();
    const bool resize = !out.target ||
        !d3d::matches(out.texture.Get(), frame.width, frame.height, DXGI_FORMAT(format));
    if (!shared && resize) {
      auto d = d3d::descriptor(frame.width, frame.height, DXGI_FORMAT(format), D3D11_BIND_RENDER_TARGET);
      out.target.Reset();
      if (FAILED(device->CreateTexture2D(&d, nullptr, &out.texture)) ||
          FAILED(device->CreateRenderTargetView(out.texture.Get(), nullptr, &out.target))) return false;
    }
    auto *target = shared ? output.Get() : out.target.Get();
    if (resize || frame.fresh || !layer) {
      const float clear[4] = {};
      context->ClearRenderTargetView(target, clear);
    }
    const D3D11_VIEWPORT port{0, 0, float(frame.width), float(frame.height), 0, 1};
    context->OMSetRenderTargets(1, &target, nullptr);
    context->RSSetViewports(1, &port);
    frame.context = context.Get();
    frame.target = target;
    return true;
  }

  bool read(const StreamingDrawFrameV1 &frame, bool layer, uint8_t *dest, size_t bytes) {
    context->ClearState();
    auto &out = layer ? overlay : effect;
    return readback.copy(device.Get(), context.Get(), out.texture.Get(), frame.width, frame.height, dest, bytes);
  }
};
} // namespace external::drawing
