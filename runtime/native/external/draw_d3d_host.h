#pragma once
#include "draw_shared_d3d.h"

namespace external::drawing {
// The presenter keeps its real device. All resource identities, dimensions
// and destination formats come from the presenter, never from the worker.
class Presenter {
  d3d::ComPtr<ID3D11Device> device;
  d3d::ComPtr<ID3D11DeviceContext> context;
  d3d::Readback readback;
  d3d::Pair pair;
  d3d::ComPtr<ID3D11ShaderResourceView> layer_view;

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
  bool eligible(const StreamingDrawFrameV1 &frame, const StreamingImageV1 &image) const {
    const uint32_t f = format(frame);
    return f && image.texture && d3d::matches(static_cast<ID3D11Texture2D *>(image.texture),
        frame.width, frame.height, DXGI_FORMAT(f));
  }
  bool layer_eligible(const StreamingDrawFrameV1 &frame) const { return format(frame) != 0; }
  int share(Host &h, Share spec, const StreamingDrawFrameV1 *) {
    layer_view.Reset();
    pair = {};
    d3d::Handle a, b;
    const bool layer = spec.op == ShareLayer;
    if (!d3d::adapter_id(device.Get(), spec.device) ||
        (!layer && !pair.input.allocate(device.Get(), spec, a)) ||
        !pair.output.allocate(device.Get(), spec, b) ||
        (layer && FAILED(device->CreateShaderResourceView(pair.output.texture.Get(), nullptr, &layer_view)))) return 0;
    return streaming_draw_share(h.channel, reinterpret_cast<const uint8_t *>(&spec),
                                layer ? UINTPTR_MAX : uintptr_t(a.value), uintptr_t(b.value));
  }
  bool publish(const StreamingDrawFrameV1 &, const StreamingImageV1 &image) {
    auto src = static_cast<ID3D11Texture2D *>(image.texture);
    d3d::ComPtr<ID3D11Device> owner;
    src->GetDevice(&owner);
    if (owner.Get() != device.Get() || !pair.acquire(0)) return false;
    context->OMSetRenderTargets(0, nullptr, nullptr);
    context->CopyResource(pair.input.texture.Get(), src);
    context->Flush();
    return pair.release(1) && SUCCEEDED(device->GetDeviceRemovedReason());
  }
  // The final composite releases key zero after unbinding its SRVs.
  bool retire(bool = true) const { return true; }
  bool sample(StreamingLayerSample &out) {
    if (!layer_view || pair.output.mutex->AcquireSync(2, 32) != S_OK) return false;
    out.view = layer_view.Get();
    out.owner = this;
    out.finish = [](void *ctx) -> int {
      auto &self = *static_cast<Presenter *>(ctx);
      self.context->Flush();
      return self.pair.output.mutex->ReleaseSync(0) == S_OK &&
             SUCCEEDED(self.device->GetDeviceRemovedReason());
    };
    return true;
  }

  bool consume(const StreamingDrawFrameV1 &frame, bool changed) {
    auto dest = texture(static_cast<ID3D11RenderTargetView *>(frame.target));
    if (!d3d::matches(dest.Get(), frame.width, frame.height, DXGI_FORMAT(format(frame)))) return false;
    // An overlay only publishes its own output. The viewer never lends it
    // the backbuffer or a surface retained by another layer.
    const bool layer = !pair.input.texture;
    if (layer ? pair.output.mutex->AcquireSync(2, 32) != S_OK : !pair.acquire(2)) return false;
    if (changed) {
      context->OMSetRenderTargets(0, nullptr, nullptr);
      context->CopyResource(dest.Get(), pair.output.texture.Get());
      context->Flush();
    }
    return (layer ? pair.output.mutex->ReleaseSync(0) == S_OK : pair.release(0)) &&
           SUCCEEDED(device->GetDeviceRemovedReason());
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
  bool upload(const StreamingDrawFrameV1 &frame, const uint8_t *data, size_t bytes, Region r) {
    const auto f = format(frame);
    if (!f || !data || !r.inside(frame.width, frame.height) || r.bytes() != bytes) return false;
    auto tex = texture(static_cast<ID3D11RenderTargetView *>(frame.target));
    if (!d3d::matches(tex.Get(), frame.width, frame.height, DXGI_FORMAT(f))) return false;
    // draw_stage clears bindings after this callback. Unbind before writing.
    context->OMSetRenderTargets(0, nullptr, nullptr);
    const D3D11_BOX box{r.x, r.y, 0, r.x + r.w, r.y + r.h, 1};
    context->UpdateSubresource(tex.Get(), 0, &box, data, r.w * 4, 0);
    return SUCCEEDED(device->GetDeviceRemovedReason());
  }
};
} // namespace external::drawing
