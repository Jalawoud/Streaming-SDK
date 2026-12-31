#pragma once
#include "draw_wire.h"
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <d3d11.h>
#include <wrl/client.h>

namespace external::drawing::d3d {
using Microsoft::WRL::ComPtr;

// DXGI uses top-down rows. Keep the original format including ten-bit SDR.
// Only uncompressed formats with exactly four bytes per pixel travel by IPC.
inline bool packed(uint32_t format) {
  return format == DXGI_FORMAT_R8G8B8A8_UNORM || format == DXGI_FORMAT_B8G8R8A8_UNORM ||
         format == DXGI_FORMAT_R10G10B10A2_UNORM;
}

inline D3D11_TEXTURE2D_DESC descriptor(uint32_t w, uint32_t h, DXGI_FORMAT format, UINT flags) {
  D3D11_TEXTURE2D_DESC d{};
  d.Width = w;
  d.Height = h;
  d.Format = format;
  d.MipLevels = d.ArraySize = d.SampleDesc.Count = 1;
  d.BindFlags = flags;
  return d;
}

inline bool matches(ID3D11Texture2D *tex, uint32_t w, uint32_t h, DXGI_FORMAT format) {
  if (!tex) return false;
  D3D11_TEXTURE2D_DESC d{};
  tex->GetDesc(&d);
  return d.Width == w && d.Height == h && d.Format == format && d.MipLevels == 1 &&
         d.ArraySize == 1 && d.SampleDesc.Count == 1;
}

class Readback {
  ComPtr<ID3D11Texture2D> staging;
 public:
  bool copy(ID3D11Device *device, ID3D11DeviceContext *ctx, ID3D11Texture2D *from,
            uint32_t w, uint32_t h, uint8_t *dest, size_t bytes) {
    return copy(device, ctx, from, w, h, dest, bytes, Region{0, 0, w, h});
  }
  bool copy(ID3D11Device *device, ID3D11DeviceContext *ctx, ID3D11Texture2D *from,
            uint32_t w, uint32_t h, uint8_t *dest, size_t bytes, Region r) {
    if (!from || !dest || !r.inside(w, h) || !bytes || r.bytes() != bytes) return false;
    D3D11_TEXTURE2D_DESC src{};
    from->GetDesc(&src);
    if (!packed(src.Format) || !matches(from, w, h, src.Format)) return false;
    ComPtr<ID3D11Device> owner;
    from->GetDevice(&owner);
    if (owner.Get() != device) return false;
    w = r.w;
    h = r.h;
    if (!matches(staging.Get(), w, h, src.Format)) {
      auto d = descriptor(w, h, src.Format, 0);
      d.Usage = D3D11_USAGE_STAGING;
      d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
      if (FAILED(device->CreateTexture2D(&d, nullptr, &staging))) return false;
    }
    const D3D11_BOX box{r.x, r.y, 0, r.x + w, r.y + h, 1};
    ctx->CopySubresourceRegion(staging.Get(), 0, 0, 0, 0, from, 0, &box);
    D3D11_MAPPED_SUBRESOURCE mapped{};
    if (FAILED(ctx->Map(staging.Get(), 0, D3D11_MAP_READ, 0, &mapped))) return false;
    const size_t pitch = size_t(w) * 4;
    const bool valid = mapped.pData && mapped.RowPitch >= pitch;
    if (valid) {
      for (size_t y = 0; y < h; ++y)
        memcpy(dest + y * pitch, static_cast<uint8_t *>(mapped.pData) + y * mapped.RowPitch, pitch);
    }
    ctx->Unmap(staging.Get(), 0);
    return valid;
  }
};
} // namespace external::drawing::d3d
