// Offscreen legacy callback control. Use the production compositor, without
// a window, swap chain or change to the caller's station. No driver fallback.
#include "../draw_stage.h"

// Exercise the actual final composite while two independent AppContainer
// workers use different shared textures on the same hardware device.
void *streaming_test_compositor_open(void) {
  return calloc(1, sizeof(DrawStage));
}

void streaming_test_compositor_close(void *stage) {
  if (stage) draw_stage_close((DrawStage *)stage);
  free(stage);
}

int streaming_test_compositor_draw(void *stage, ID3D11Device *device, ID3D11DeviceContext *context,
                                  ID3D11Texture2D *texture, ID3D11RenderTargetView *target,
                                  StreamingDrawFrameV1 *frame, DrawInputs *in) {
  return draw_stage_run((DrawStage *)stage, device, context, texture, target, frame, in);
}

ID3D11Device *streaming_test_callback_device(int hardware) {
  int result = 0;
  ID3D11Device *dev = NULL;
  IDXGIDevice *dxgi = NULL;
  IDXGIAdapter *adapter = NULL;
  DXGI_ADAPTER_DESC desc;
  OK(D3D11CreateDevice(NULL, hardware ? D3D_DRIVER_TYPE_HARDWARE : D3D_DRIVER_TYPE_WARP,
                       NULL, 0, NULL, 0, D3D11_SDK_VERSION, &dev, NULL, NULL));
  OK(ID3D11Device_QueryInterface(dev, &IID_IDXGIDevice, (void **)&dxgi));
  OK(IDXGIDevice_GetAdapter(dxgi, &adapter));
  OK(IDXGIAdapter_GetDesc(adapter, &desc));
  fprintf(stderr, "[dxgi] callback %s adapter %ls, PCI %04x:%04x\n",
          hardware ? "hardware" : "software WARP", desc.Description, desc.VendorId, desc.DeviceId);
  CHECK((desc.VendorId == 0x1414 && desc.DeviceId == 0x008c) == !hardware);
done:
  if (adapter) IDXGIAdapter_Release(adapter);
  if (dxgi) IDXGIDevice_Release(dxgi);
  if (result) {
    fprintf(stderr, "D3D11 callback device failed at dxgi_callbacks.h:%d\n", result);
    if (dev) ID3D11Device_Release(dev);
    return NULL;
  }
  return dev;
}

void streaming_test_callback_close(ID3D11Device *dev) {
  ID3D11Device_Release(dev);
}

enum { SIDE = 64 };
int streaming_test_callback_source(void *ctx, StreamingSourceFn read, int mode) {
  StreamingSourceImageV1 image = {.size = sizeof(image)};
  const uint64_t deadline = GetTickCount64() + 3000;
  for (;;) {
    int32_t status = read(ctx, 1, &image);
    if (status == 1) break;
    if (status != 0 || GetTickCount64() >= deadline) return __LINE__;
    Sleep(2);
  }
  if (mode < 0) {
    if (image.width != SIDE || image.height != SIDE || image.pixels || !image.view ||
        image.id != STREAMING_DRAW_D3D11) return __LINE__;
    D3D11_SHADER_RESOURCE_VIEW_DESC desc;
    ID3D11ShaderResourceView_GetDesc((ID3D11ShaderResourceView *)image.view, &desc);
    return desc.Format == DXGI_FORMAT_R8G8B8A8_UNORM ? 0 : __LINE__;
  }
  if (image.width != SIDE || image.height != SIDE || !image.pixels || image.view ||
      image.stride < SIDE*4 || image.format != STREAMING_SOURCE_RGBA8 ||
      image.id != (mode ? STREAMING_DRAW_PIXELS : STREAMING_DRAW_D3D11)) return __LINE__;
  for (unsigned y = 0; y < SIDE; ++y) for (unsigned x = 0; x < SIDE*4; ++x)
    if (image.pixels[y*image.stride + x] != 255) return __LINE__;
  fprintf(stderr, "[dxgi] independent source backend=%u all 64x64 RGBA8 codes checked\n", (unsigned)image.id);
  return 0;
}

int streaming_test_callback_pixels(ID3D11Device *dev, void *draw, StreamingEffectFn effect,
                                   StreamingLayerFn layer, void *source, StreamingSourceFn read, int ten) {
  int result = 0;
  ID3D11DeviceContext *ctx = NULL;
  ID3D11Texture2D *back = NULL, *staging = NULL;
  ID3D11RenderTargetView *target = NULL;
  DrawStage stage = {0};
  ID3D11Device_GetImmediateContext(dev, &ctx);
  CHECK(ctx);
  D3D11_TEXTURE2D_DESC d = {0};
  d.Width = d.Height = SIDE;
  d.MipLevels = d.ArraySize = d.SampleDesc.Count = 1;
  d.Format = ten ? DXGI_FORMAT_R10G10B10A2_UNORM : DXGI_FORMAT_R8G8B8A8_UNORM;
  d.BindFlags = D3D11_BIND_RENDER_TARGET;
  OK(ID3D11Device_CreateTexture2D(dev, &d, NULL, &back));
  OK(ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)back, NULL, &target));
  d.BindFlags = 0; d.Usage = D3D11_USAGE_STAGING; d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
  OK(ID3D11Device_CreateTexture2D(dev, &d, NULL, &staging));
  LayerInput panel = {.context = draw, .id = "core.video-draw.dxhistory", .run = layer,
                      .flags = STREAMING_DRAW_PICTURE};
  SourceInput src = {source, read, "core.video-source.dxhistory", 0};
  DrawInputs inputs = {.effect = {.id = panel.id, .context = draw, .run = effect,
                                  .flags = STREAMING_DRAW_PREVIOUS},
                       .layer = &panel, .layers = 1, .source = &src, .sources = 1};
  const unsigned shown[] = {1, 1, 2, 2, 5};
  const unsigned flags[] = {8, 4, 1, 2, 3};
  const unsigned bits = ten ? 10 : 8;
  const unsigned mask = (1u << bits) - 1;
  for (unsigned id = 1; id <= 5; ++id) {
    if (id == 5) draw_stage_reset(&stage);
    uint32_t input[SIDE*SIDE];
    unsigned v = id * 39;
    for (unsigned i = 0; i < SIDE*SIDE; ++i)
      input[i] = (ten ? 0xc0000000u : 0xff000000u) | v | (v << bits) | (v << (2*bits));
    ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)back, 0, NULL, input, SIDE*4, 0);
    // The generated third frame must not enter history. Reset clears it.
    StreamingFrameMeta meta = {.tags = {id == 3 ? 0 : id, 0, 0, (uint32_t)ten}};
    StreamingDrawFrameV1 frame = {.size = sizeof(frame), .frame = &meta, .id = id,
        .now_us = 16000 * id, .width = SIDE, .height = SIDE, .context = ctx,
        .colour = ten ? STREAMING_COLOUR_PQ_BT2020 : STREAMING_COLOUR_SRGB,
        .picture = {{0,0,1,1}, {0,0,1,1}}};
    CHECK(draw_stage_run(&stage, dev, ctx, back, target, &frame, &inputs));
    CHECK(inputs.ran && inputs.effect.result == 1 && panel.result == 1 &&
          panel.shown == flags[id-1] && src.result == 1);
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)staging, (ID3D11Resource *)back);
    D3D11_MAPPED_SUBRESOURCE mapped;
    OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &mapped));
    unsigned wrong = 0;
    for (unsigned y = 0; y < SIDE; ++y) {
      const uint32_t *row = (const uint32_t *)((const uint8_t *)mapped.pData + y * mapped.RowPitch);
      for (unsigned x = 0; x < SIDE; ++x) for (unsigned c = 0; c < 3; ++c) {
        const unsigned code = (row[x] >> (c*bits)) & mask;
        // Compositor white is 203 nits, ST 2084 PQ code 594 at 10 bits.
        if (x < SIDE/2) wrong += code != shown[id-1] * 39;
        else wrong += ten ? (code < 593 || code > 595) : code != 255;
      }
    }
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)staging, 0);
    fprintf(stderr, "[dxgi] %s id=%u history=%u layer=%u mismatched channels=%u\n",
            ten ? "PQ_BT2020 RGB10" : "sRGB RGB8", id, shown[id-1], panel.shown, wrong);
    CHECK(!wrong);
  }
done:
  if (ctx) ID3D11DeviceContext_ClearState(ctx);
  draw_stage_close(&stage);
  if (staging) ID3D11Texture2D_Release(staging);
  if (target) ID3D11RenderTargetView_Release(target);
  if (back) ID3D11Texture2D_Release(back);
  if (ctx) ID3D11DeviceContext_Release(ctx);
  return result;
}
