// Exercise the same read-only shared NT handle used by Windows capture.
#include <d3d11_1.h>
#include <dxgi1_2.h>
#include <wrl/client.h>
#include <streaming_portable.hpp>

#include <cstdint>
#include <cstdio>
#include <cstring>
#include <stdexcept>
#include <utility>
#include <variant>

using Microsoft::WRL::ComPtr;

namespace {
struct SharedHandle {
    SharedHandle() = default;
    SharedHandle(const SharedHandle&) = delete;
    SharedHandle& operator=(const SharedHandle&) = delete;
    ~SharedHandle() { if (value) CloseHandle(value); }
    HANDLE value = nullptr;
};

int unavailable(const char* operation, HRESULT status) {
    std::fprintf(stderr, "D3D11 %s unavailable (0x%08lx)\n", operation, static_cast<unsigned long>(status));
    return 77;
}

// Readback is strictly a test oracle. No pixel copies occur in the SDK.
std::uint32_t read_pixel(ID3D11DeviceContext* context, ID3D11Texture2D* staging, ID3D11Texture2D* source) {
    // A failed CopyResource must not leave a passing value from a previous read.
    D3D11_MAPPED_SUBRESOURCE view{};
    if (FAILED(context->Map(staging, 0, D3D11_MAP_WRITE, 0, &view)))
        throw std::runtime_error("Cannot clear the D3D11 readback pixel");
    std::memset(view.pData, 0, sizeof(std::uint32_t));
    context->Unmap(staging, 0);
    context->CopyResource(staging, source);
    if (FAILED(context->Map(staging, 0, D3D11_MAP_READ, 0, &view)))
        throw std::runtime_error("Cannot map the D3D11 test texture");
    std::uint32_t pixel;
    std::memcpy(&pixel, view.pData, sizeof pixel);
    context->Unmap(staging, 0);
    return pixel;
}
} // namespace

int main() try {
    using namespace streaming;
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    HRESULT hr = D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_WARP, nullptr, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                                   nullptr, 0, D3D11_SDK_VERSION, &device, nullptr, &context);
    if (FAILED(hr)) return unavailable("software device", hr);
    ComPtr<ID3D11Device1> importer;
    if (FAILED(hr = device.As(&importer))) return unavailable("device 1", hr);

    D3D11_TEXTURE2D_DESC desc{};
    desc.Width = desc.Height = 2;
    desc.MipLevels = desc.SampleDesc.Count = desc.ArraySize = 1;
    desc.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    desc.BindFlags = D3D11_BIND_SHADER_RESOURCE;
    desc.MiscFlags = D3D11_RESOURCE_MISC_SHARED | D3D11_RESOURCE_MISC_SHARED_NTHANDLE;
    const std::uint32_t pixels[] = {0xFFAABBCCu, 1, 2, 3};
    const D3D11_SUBRESOURCE_DATA initial{pixels, 8, 0};
    ComPtr<ID3D11Texture2D> texture;
    if (FAILED(hr = device->CreateTexture2D(&desc, &initial, &texture)))
        return unavailable("shared textures", hr);
    ComPtr<IDXGIResource1> resource;
    if (FAILED(hr = texture.As(&resource))) return unavailable("DXGI resource 1", hr);
    SharedHandle shared;
    hr = resource->CreateSharedHandle(nullptr, DXGI_SHARED_RESOURCE_READ, nullptr, &shared.value);
    if (FAILED(hr)) return unavailable("shared NT handle", hr);

    desc.BindFlags = desc.MiscFlags = 0;
    desc.Usage = D3D11_USAGE_STAGING;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ | D3D11_CPU_ACCESS_WRITE;
    ComPtr<ID3D11Texture2D> staging;
    if (FAILED(device->CreateTexture2D(&desc, nullptr, &staging)))
        throw std::runtime_error("Cannot allocate the D3D11 readback texture");
    // The blocking map completes the producer's writes before publication.
    if (read_pixel(context.Get(), staging.Get(), texture.Get()) != pixels[0])
        throw std::runtime_error("Unexpected host texture contents");
    const auto read_shared = [&](HANDLE handle) {
        ComPtr<ID3D11Texture2D> opened;
        if (FAILED(importer->OpenSharedResource1(handle, IID_PPV_ARGS(&opened))))
            throw std::runtime_error("Cannot import the borrowed NT handle");
        return read_pixel(context.Get(), staging.Get(), opened.Get());
    };
    const auto handle = reinterpret_cast<std::uintptr_t>(shared.value);
    std::uint32_t observed = 0;
    Hooks hooks;
    hooks.observe = [&](const StreamInfo&, const MediaView& view) {
        const auto& video = std::get<NativeVideo>(view.content);
        if (video.storage != SurfaceKind::D3D11 || video.format != PixelFormat::Bgra8 ||
            video.handle != handle || video.subresource != 0 || video.width != 2 || video.height != 2)
            throw std::runtime_error("The D3D11 view changed across the ABI");
        observed = read_shared(reinterpret_cast<HANDLE>(static_cast<std::uintptr_t>(video.handle)));
        return Outcome{};
    };
    auto plugin = Host{}.attach(std::move(hooks));
    const NativeVideo frame{2, 2, PixelFormat::Bgra8, SurfaceKind::D3D11, handle, 0};
    if (!plugin.capabilities().observe ||
        plugin.observe(StreamInfo{}, MediaView{1, 0, frame}).action != Action::Fulfilled ||
        observed != pixels[0])
        throw std::runtime_error("The observer did not read the shared pixel");
    if (plugin.close() != VS_OK || read_shared(shared.value) != pixels[0])
        throw std::runtime_error("The host lost its shared texture after observation");
    std::printf("D3D11 observer and host both read pixel 0x%08x through the shared NT handle\n", observed);
    return 0;
} catch (const std::exception& error) {
    std::fprintf(stderr, "%s\n", error.what());
    return 1;
}
