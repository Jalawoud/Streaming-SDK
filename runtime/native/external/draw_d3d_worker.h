#pragma once
#include "draw_d3d.h"

namespace external::drawing {
// A private software device per draw instance. No swap chain, shared handle,
// host texture or command buffer crosses into the worker.
class Canvas {
  d3d::ComPtr<ID3D11Device> device;
  d3d::ComPtr<ID3D11DeviceContext> context;
  d3d::Readback readback;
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
    if (FAILED(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_WARP, nullptr,
                                 D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0,
                                 D3D11_SDK_VERSION, &device, nullptr, &context))) return false;
    info.device = device.Get();
    info.backend = STREAMING_DRAW_D3D11;
    return true;
  }
  bool current() const { return device && SUCCEEDED(device->GetDeviceRemovedReason()); }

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

  bool begin(StreamingDrawFrameV1 &frame, bool layer, uint32_t format) {
    if (!d3d::packed(format) || !pixels(frame.width, frame.height)) return false;
    auto &out = layer ? overlay : effect;
    context->ClearState();
    const bool resize = !out.target ||
        !d3d::matches(out.texture.Get(), frame.width, frame.height, DXGI_FORMAT(format));
    if (resize) {
      auto d = d3d::descriptor(frame.width, frame.height, DXGI_FORMAT(format), D3D11_BIND_RENDER_TARGET);
      out.target.Reset();
      if (FAILED(device->CreateTexture2D(&d, nullptr, &out.texture)) ||
          FAILED(device->CreateRenderTargetView(out.texture.Get(), nullptr, &out.target))) return false;
    }
    if (resize || frame.fresh || !layer) {
      const float clear[4] = {};
      context->ClearRenderTargetView(out.target.Get(), clear);
    }
    const D3D11_VIEWPORT port{0, 0, float(frame.width), float(frame.height), 0, 1};
    context->OMSetRenderTargets(1, out.target.GetAddressOf(), nullptr);
    context->RSSetViewports(1, &port);
    frame.context = context.Get();
    frame.target = out.target.Get();
    return true;
  }

  bool read(const StreamingDrawFrameV1 &frame, bool layer, uint8_t *dest, size_t bytes) {
    context->ClearState();
    auto &out = layer ? overlay : effect;
    return readback.copy(device.Get(), context.Get(), out.texture.Get(), frame.width, frame.height, dest, bytes);
  }
};
} // namespace external::drawing
