#pragma once
#include "draw_d3d.h"

namespace external::drawing {
// The presenter keeps its real device. All resource identities, dimensions
// and destination formats come from the presenter, never from the worker.
class Presenter {
  d3d::ComPtr<ID3D11Device> device;
  d3d::ComPtr<ID3D11DeviceContext> context;
  d3d::Readback readback;

  static d3d::ComPtr<ID3D11Texture2D> texture(ID3D11View *view) {
    d3d::ComPtr<ID3D11Texture2D> tex;
    if (view) {
      d3d::ComPtr<ID3D11Resource> resource;
      view->GetResource(&resource);
      if (resource) resource.As(&tex);
    }
    return tex;
  }
 public:
  bool open(const Host &, const StreamingDrawOpenV1 &info) {
    if (info.backend != STREAMING_DRAW_D3D11 || !info.device) return false;
    device = static_cast<ID3D11Device *>(info.device);
    device->GetImmediateContext(&context);
    return context.Get() != nullptr;
  }
  uint32_t format(const StreamingDrawFrameV1 &frame) const {
    if (!frame.target || context.Get() != frame.context) return 0;
    D3D11_RENDER_TARGET_VIEW_DESC d{};
    static_cast<ID3D11RenderTargetView *>(frame.target)->GetDesc(&d);
    return d.ViewDimension == D3D11_RTV_DIMENSION_TEXTURE2D && !d.Texture2D.MipSlice &&
           d3d::packed(d.Format) ? uint32_t(d.Format) : 0;
  }
  bool read(const StreamingImageV1 &image, uint8_t *dest, size_t bytes, uint32_t &format) {
    auto tex = image.texture
      ? d3d::ComPtr<ID3D11Texture2D>(static_cast<ID3D11Texture2D *>(image.texture))
      : texture(static_cast<ID3D11ShaderResourceView *>(image.view));
    if (!tex) return false;
    D3D11_TEXTURE2D_DESC d{};
    tex->GetDesc(&d);
    format = d.Format;
    return readback.copy(device.Get(), context.Get(), tex.Get(), image.width, image.height, dest, bytes);
  }
  bool upload(const StreamingDrawFrameV1 &frame, const uint8_t *data, size_t bytes) {
    const auto f = format(frame);
    if (!f || !data || !bytes || pixels(frame.width, frame.height) != bytes) return false;
    auto tex = texture(static_cast<ID3D11RenderTargetView *>(frame.target));
    if (!d3d::matches(tex.Get(), frame.width, frame.height, DXGI_FORMAT(f))) return false;
    // draw_stage clears bindings after this callback. Unbind before writing.
    context->OMSetRenderTargets(0, nullptr, nullptr);
    context->UpdateSubresource(tex.Get(), 0, nullptr, data, frame.width * 4, 0);
    return SUCCEEDED(device->GetDeviceRemovedReason());
  }
};
} // namespace external::drawing
