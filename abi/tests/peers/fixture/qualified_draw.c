// Host-owned, offscreen 128x64 device. No window station switch or Present.
// A two-pixel margin around the central half keeps filtered edge texels green.
#include <stdint.h>
#include <stdio.h>
#include <string.h>

enum { WIDTH = 128, HEIGHT = 64, ROW = 4 * WIDTH };

#ifdef _WIN32
#define COBJMACROS
#include <d3d11.h>
#include "draw_provider.h"

#define EXPORT __declspec(dllexport)
#define OK(expr) do { if (FAILED(expr)) { \
    fprintf(stderr, "D3D11 fixture failure at line %d\n", __LINE__); goto done; \
} } while (0)

// The public provider header exports this symbol on MSVC. The host helper
// lives outside the provider directory and offers no plugin table.
EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) { return NULL; }

static ID3D11Device *device;
static ID3D11DeviceContext *context;
static ID3D11Texture2D *back, *staging;
static ID3D11RenderTargetView *target;
static StreamingDrawFrameV1 frame;

EXPORT void *test_device(int hardware) {
    IDXGIDevice *dxgi = NULL;
    IDXGIAdapter *adapter = NULL;
    DXGI_ADAPTER_DESC info;
    void *result = NULL;
    OK(D3D11CreateDevice(NULL, hardware ? D3D_DRIVER_TYPE_HARDWARE : D3D_DRIVER_TYPE_WARP,
                         NULL, 0, NULL, 0, D3D11_SDK_VERSION, &device, NULL, &context));
    OK(ID3D11Device_QueryInterface(device, &IID_IDXGIDevice, (void **)&dxgi));
    OK(IDXGIDevice_GetAdapter(dxgi, &adapter));
    OK(IDXGIAdapter_GetDesc(adapter, &info));
    fprintf(stderr, "D3D11 adapter %ls PCI %04x:%04x\n", info.Description, info.VendorId, info.DeviceId);
    if ((info.VendorId == 0x1414 && info.DeviceId == 0x008c) != !hardware) goto done;
    D3D11_TEXTURE2D_DESC desc = {0};
    desc.Width = WIDTH;
    desc.Height = HEIGHT;
    desc.SampleDesc.Count = desc.ArraySize = desc.MipLevels = 1;
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.BindFlags = D3D11_BIND_RENDER_TARGET;
    OK(ID3D11Device_CreateTexture2D(device, &desc, NULL, &back));
    OK(ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)back, NULL, &target));
    desc.BindFlags = 0;
    desc.Usage = D3D11_USAGE_STAGING;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    OK(ID3D11Device_CreateTexture2D(device, &desc, NULL, &staging));
    static const StreamingFrameMeta meta = {.tags = {1,0,0,0}};
    frame = (StreamingDrawFrameV1){
        .size = sizeof(frame), .id = 1, .frame = &meta, .now_us = 33334,
        .width = WIDTH, .height = HEIGHT, .colour = STREAMING_COLOUR_SRGB,
        .picture = {{0,0,1,1}, {0,0,1,1}}, .target = target, .context = context,
    };
    result = device;
done:
    if (adapter) IDXGIAdapter_Release(adapter);
    if (dxgi) IDXGIDevice_Release(dxgi);
    return result;
}

EXPORT void *test_back(void) { return back; }
EXPORT void *test_frame(size_t *size) { *size = sizeof(frame); return &frame; }

EXPORT int test_paint(void) {
    uint32_t src[HEIGHT][WIDTH];
    for (int y = 0; y < HEIGHT; ++y) for (int x = 0; x < WIDTH; ++x)
        src[y][x] = x >= 30 && x < 98 && y >= 14 && y < 50 ? 0xff00ff00u : 0xff000000u;
    ID3D11DeviceContext_UpdateSubresource(context, (ID3D11Resource *)back, 0, NULL, src, ROW, 0);
    return 1;
}

EXPORT int test_pixels(uint8_t *dst) {
    D3D11_MAPPED_SUBRESOURCE map;
    ID3D11DeviceContext_CopyResource(context, (ID3D11Resource *)staging, (ID3D11Resource *)back);
    if (FAILED(ID3D11DeviceContext_Map(context, (ID3D11Resource *)staging,
                                      0, D3D11_MAP_READ, 0, &map))) return 0;
    for (int y = 0; y < HEIGHT; ++y)
        memcpy(dst + y * ROW, (const uint8_t *)map.pData + y * map.RowPitch, ROW);
    ID3D11DeviceContext_Unmap(context, (ID3D11Resource *)staging, 0);
    return 1;
}

EXPORT void test_close(void) {
    if (context) ID3D11DeviceContext_ClearState(context);
    if (target) ID3D11RenderTargetView_Release(target);
    if (back) ID3D11Texture2D_Release(back);
    if (staging) ID3D11Texture2D_Release(staging);
    if (context) ID3D11DeviceContext_Release(context);
    if (device) ID3D11Device_Release(device);
}

#else
#include <SDL.h>
#ifdef TEST_GLES
#include <SDL_opengles2.h>
#else
#include <SDL_opengl.h>
#endif

static SDL_Window *window;
static SDL_Renderer *renderer;

void *test_device(int hardware) {
    SDL_SetMainReady();
    if (SDL_Init(SDL_INIT_VIDEO) || strcmp(SDL_GetCurrentVideoDriver(), "offscreen")) return NULL;
#ifdef TEST_GLES
    if (SDL_GL_SetAttribute(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES) ||
        SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 3) ||
        SDL_GL_SetAttribute(SDL_GL_CONTEXT_MINOR_VERSION, 0)) return NULL;
#endif
    window = SDL_CreateWindow("draw", 0, 0, WIDTH, HEIGHT, SDL_WINDOW_HIDDEN | SDL_WINDOW_OPENGL);
    if (!window) return NULL;
    renderer = SDL_CreateRenderer(window, -1, SDL_RENDERER_ACCELERATED);
    if (!renderer) return NULL;
    const char *name = (const char *)glGetString(GL_RENDERER);
    const char *version = (const char *)glGetString(GL_VERSION);
    if (!name || !version) return NULL;
    fprintf(stderr, "GL adapter %s version %s\n", name, version);
    const int software = strstr(name, "llvmpipe") || strstr(name, "softpipe") ||
                         strstr(name, "Software Rasterizer") || strstr(name, "SwiftShader");
    if (hardware ? software : !software) return NULL;
    return renderer;
}

int test_paint(void) {
    const SDL_Rect center = {30, 14, 68, 36};
    return !SDL_SetRenderDrawColor(renderer, 0, 0, 0, 255) &&
           !SDL_RenderClear(renderer) &&
           !SDL_SetRenderDrawColor(renderer, 0, 255, 0, 255) &&
           !SDL_RenderFillRect(renderer, &center) && !SDL_RenderFlush(renderer);
}

int test_pixels(uint8_t *dst) {
    glReadPixels(0, 0, WIDTH, HEIGHT, GL_RGBA, GL_UNSIGNED_BYTE, dst);
    return glGetError() == GL_NO_ERROR;
}

void test_close(void) {
    if (renderer) SDL_DestroyRenderer(renderer);
    if (window) SDL_DestroyWindow(window);
    SDL_Quit();
}
#endif
