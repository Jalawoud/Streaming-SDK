#pragma once
#include "draw_d3d.h"
#include <d3d11_1.h>
#include <dxgi1_2.h>

namespace external::drawing::d3d {
struct Handle {
  HANDLE value = nullptr;
  Handle() = default;
  Handle(const Handle &) = delete;
  ~Handle() { if (value) CloseHandle(value); }
};

// Use an unnamed NT handle, never a globally discoverable legacy DXGI token.
// Each allocation has a keyed mutex. Only a successful AcquireSync grants
// ownership (WAIT_TIMEOUT and WAIT_ABANDONED are non-negative).
struct Surface {
  ComPtr<ID3D11Texture2D> texture;
  ComPtr<IDXGIKeyedMutex> mutex;

  bool allocate(ID3D11Device *device, const Share &s, Handle &handle) {
    auto d = descriptor(s.width, s.height, DXGI_FORMAT(s.format),
                        D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE);
    d.MiscFlags = D3D11_RESOURCE_MISC_SHARED_NTHANDLE | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX;
    ComPtr<IDXGIResource1> resource;
    ComPtr<ID3D11RenderTargetView> clear;
    if (FAILED(device->CreateTexture2D(&d, nullptr, &texture)) ||
        FAILED(texture.As(&mutex)) || FAILED(texture.As(&resource)) ||
        FAILED(device->CreateRenderTargetView(texture.Get(), nullptr, &clear)) ||
        mutex->AcquireSync(0, 32) != S_OK) return false;
    ComPtr<ID3D11DeviceContext> context;
    device->GetImmediateContext(&context);
    const float black[4] = {};
    context->ClearRenderTargetView(clear.Get(), black);
    // Submit the initial clear before transferring ownership. A keyed
    // mutex is not a substitute for flushing the writing D3D11 context.
    context->Flush();
    return mutex->ReleaseSync(3) == S_OK &&
           SUCCEEDED(resource->CreateSharedHandle(nullptr, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE,
                                                 nullptr, &handle.value));
  }

  bool open(ID3D11Device1 *device, const Share &s, HANDLE h) {
    return SUCCEEDED(device->OpenSharedResource1(h, IID_PPV_ARGS(&texture))) &&
           matches(texture.Get(), s.width, s.height, DXGI_FORMAT(s.format)) &&
           SUCCEEDED(texture.As(&mutex)) &&
           // Only an alias of the offered surface can acquire the initial
           // key. Fail negotiation before advertising the accelerated path.
           mutex->AcquireSync(3, 32) == S_OK && mutex->ReleaseSync(0) == S_OK;
  }
};

struct Pair {
  Surface input, output;
  bool acquire(UINT64 key) {
    if (input.mutex->AcquireSync(key, 32) != S_OK) return false;
    if (output.mutex->AcquireSync(key, 32) == S_OK) return true;
    input.mutex->ReleaseSync(key);
    return false;
  }
  bool release(UINT64 key) {
    const auto a = output.mutex->ReleaseSync(key);
    const auto b = input.mutex->ReleaseSync(key);
    return a == S_OK && b == S_OK;
  }
};

inline bool adapter_id(ID3D11Device *device, uint8_t (&id)[16]) {
  ComPtr<IDXGIDevice> dxgi;
  ComPtr<IDXGIAdapter> adapter;
  DXGI_ADAPTER_DESC desc{};
  if (FAILED(device->QueryInterface(IID_PPV_ARGS(&dxgi))) || FAILED(dxgi->GetAdapter(&adapter)) ||
      FAILED(adapter->GetDesc(&desc))) return false;
  memcpy(id, &desc.AdapterLuid, sizeof(desc.AdapterLuid));
  return true;
}
}
