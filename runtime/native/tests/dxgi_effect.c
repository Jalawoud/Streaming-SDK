// Offscreen Windows qualification. No surface, display mode or user session
// changes. Production code owns the textures, program, bindings and conversion.
#define COBJMACROS
#include <d3d11.h>
#include <stdio.h>
#include <stdlib.h>
// This test uses only the upload, shader and scaling helpers from the
// presenter's implementation header. Keep normal diagnostics elsewhere.
#ifdef __GNUC__
#pragma GCC diagnostic push
#pragma GCC diagnostic ignored "-Wunused-function"
#endif
#include "../dxgi_blit.h"
#ifdef __GNUC__
#pragma GCC diagnostic pop
#endif

enum { W = 128, H = 64, PIXELS = W*2*H*2, CASES = 5 };
#define CHECK(x) do { if (!(x)) { result = __LINE__; goto done; } } while (0)
#define OK(x) CHECK(SUCCEEDED(x))

static int pixels_test(ID3D11Device *dev, ID3D11DeviceContext *ctx,
                       const StreamingEffectPlanV1 *plans, int ten, int hardware, uint32_t *output) {
  int result = 0;
  VideoBlit blit = {0};
  ID3D11Texture2D *target = NULL, *staging = NULL;
  ID3D11RenderTargetView *rt = NULL;
  const DXGI_FORMAT format = ten ? DXGI_FORMAT_R10G10B10A2_UNORM : DXGI_FORMAT_R8G8B8A8_UNORM;
  OK(blit_open(&blit, dev, W, H, format));
  OK(blit_prepare_effect(&blit, dev));
  if (ten) OK(blit_open_planar10(&blit, dev, W, H, 0));
  D3D11_TEXTURE2D_DESC d = {0};
  d.Width = W*2; d.Height = H*2;
  d.MipLevels = d.ArraySize = d.SampleDesc.Count = 1;
  d.Format = format;
  d.BindFlags = D3D11_BIND_RENDER_TARGET;
  OK(ID3D11Device_CreateTexture2D(dev, &d, NULL, &target));
  OK(ID3D11Device_CreateRenderTargetView(dev, (ID3D11Resource *)target, NULL, &rt));
  d.BindFlags = 0; d.Usage = D3D11_USAGE_STAGING; d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
  OK(ID3D11Device_CreateTexture2D(dev, &d, NULL, &staging));

  uint32_t rgb[W*H];
  uint16_t y[W*H], uv[W*H/4];
  for (unsigned i = 0; i < W*H; ++i) {
    const unsigned x = i % W, code = x < 48 ? 28 + 4*(x/16) : x < W/2 ? 60 : 191;
    rgb[i] = 0xff000000u | code * 0x010101u;
    y[i] = (uint16_t)(64 + 4*code);
    if (i < W*H/4) uv[i] = 512;
  }
  const uint8_t *planes[] = {(const uint8_t *)y, (const uint8_t *)uv, (const uint8_t *)uv};
  const int pitch[] = {2*W, W, W};
  const StreamingEffectPlanV1 invalid = {sizeof(invalid), 1, 17, 2};
  for (unsigned test = 0; test <= CASES; ++test) {
    // A rejected proposal must clear the preceding plan.
    CHECK(blit_set_effect(&blit, test == CASES ? &invalid : &plans[test]) ==
          (test == CASES ? -1 : 1));
    if (ten) {
      OK(blit_draw_planar10(&blit, ctx, rt, planes, pitch, W, H, W*2, H*2, 0, BLIT_BT709));
    } else {
      OK(blit_draw(&blit, ctx, rt, (const uint8_t *)rgb, W, H, W*2, H*2, 0));
    }
    ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)staging, (ID3D11Resource *)target);
    D3D11_MAPPED_SUBRESOURCE mapped;
    OK(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &mapped));
    uint32_t *values = output + test*PIXELS;
    for (unsigned row = 0; row < H*2; ++row)
      memcpy(values + row*W*2, (const uint8_t *)mapped.pData + row*mapped.RowPitch, W*2*4);
    ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)staging, 0);
    unsigned changed = 0;
    for (unsigned i = 0; i < PIXELS; ++i) changed += values[i] != output[i];
    fprintf(stderr, "[dxgi] RGB%d case %u changed %u / %u\n", ten ? 10 : 8, test, changed, PIXELS);
    if (test && test < CASES) CHECK(changed > 0 && changed < PIXELS);
    if (test == CASES) CHECK(changed == 0);
  }
  const unsigned mask = ten ? 1023u : 255u;
  CHECK(plans[0].scale == STREAMING_SCALE_LINEAR);
  CHECK(plans[1].scale == STREAMING_SCALE_SHARP_BILINEAR);
  // Interpolation at 2x uses 1/4 and 3/4 weights. For limited BT.709
  // the neutral ramp's ten-bit code is round((Y-64)*1023/876).
  const int expected8[] = {60, 93, 158, 191};
  const int expected10[] = {280, 433, 739, 892};
  const int *expected = ten ? expected10 : expected8;
#define VALUE(n, i) (output[(n)*PIXELS + (i)] & mask)
  for (unsigned i = 0; i < 3; ++i)
    fprintf(stderr, "[dxgi] case %u hard edge %u,%u, low-contrast band %u,%u\n",
            i, VALUE(i, W-1), VALUE(i, W), VALUE(i, 29), VALUE(i, 34));
  CHECK(VALUE(1, W-1) < VALUE(0, W-1) && VALUE(1, W) > VALUE(0, W));
  // At x=W-1 the RGB8 reference is 60 + 0.25*(191-60) = 92.75.
  // WARP returns 92 from the direct copy shader and 93 when it samples
  // the computed coordinate. Allow one output code only for WARP's two
  // interpolated columns. Require exact plateaus, hardware and bypass.
  for (unsigned x = W-2; x <= W+1; ++x) {
    const int rounding = !hardware && (x == W-1 || x == W);
    for (unsigned row = 0; row < 2*H; ++row) {
      const unsigned i = row*W*2 + x;
      for (unsigned channel = 0; channel < 3; ++channel) {
        unsigned shift = channel * (ten ? 10 : 8);
        int before = (output[i] >> shift) & mask;
        int after = (output[2*PIXELS+i] >> shift) & mask;
        CHECK(abs(before - expected[x-(W-2)]) <= rounding);
        CHECK(abs(after - before) <= rounding);
      }
    }
  }
  fprintf(stderr, "[dxgi] STREAMING_SCALE_LINEAR RGB%d checked all channels and %d rows\n",
          ten ? 10 : 8, H*2);
  CHECK(VALUE(2, 29) > VALUE(0, 29) && VALUE(2, 34) < VALUE(0, 34));
  unsigned low = mask, high = 0;
  for (unsigned row = 0; row < 4; ++row) for (unsigned x = 192; x < 196; ++x) {
    unsigned sample = VALUE(3, x + row*2*W);
    if (sample < low) low = sample;
    if (sample > high) high = sample;
  }
  CHECK(high > low && high - low <= 2 && low + 1 >= VALUE(0, 192) && high <= VALUE(0, 192) + 1);
#undef VALUE

done:
  ID3D11DeviceContext_ClearState(ctx);
  if (staging) ID3D11Texture2D_Release(staging);
  if (rt) ID3D11RenderTargetView_Release(rt);
  if (target) ID3D11Texture2D_Release(target);
  blit_close(&blit);
  return result;
}

// The Rust fixture supplies records from actual native and AppContainer opens.
// A standalone build checks the presenter using known input records.
int streaming_test_dxgi_effect(const StreamingEffectPlanV1 *plans, int hardware,
                               uint32_t *output, size_t count) {
  int result = 0;
  ID3D11Device *dev = NULL;
  ID3D11DeviceContext *ctx = NULL;
  IDXGIDevice *dxgi = NULL;
  IDXGIAdapter *adapter = NULL;
  DXGI_ADAPTER_DESC desc;
  CHECK(plans && output && count == 2*(CASES+1)*PIXELS);
  OK(D3D11CreateDevice(NULL, hardware ? D3D_DRIVER_TYPE_HARDWARE : D3D_DRIVER_TYPE_WARP,
                       NULL, 0, NULL, 0, D3D11_SDK_VERSION, &dev, NULL, &ctx));
  OK(ID3D11Device_QueryInterface(dev, &IID_IDXGIDevice, (void **)&dxgi));
  OK(IDXGIDevice_GetAdapter(dxgi, &adapter));
  OK(IDXGIAdapter_GetDesc(adapter, &desc));
  fprintf(stderr, "[dxgi] %s adapter %ls, PCI %04x:%04x\n",
          hardware ? "hardware" : "software WARP", desc.Description, desc.VendorId, desc.DeviceId);
  for (int ten = 0; ten <= 1; ++ten) {
    result = pixels_test(dev, ctx, plans, ten, hardware, output + ten*(CASES+1)*PIXELS);
    if (result) break;
  }
done:
  if (adapter) IDXGIAdapter_Release(adapter);
  if (dxgi) IDXGIDevice_Release(dxgi);
  if (ctx) ID3D11DeviceContext_Release(ctx);
  if (dev) ID3D11Device_Release(dev);
  if (result) fprintf(stderr, "D3D11 effect test failed at dxgi_effect.c:%d\n", result);
  return result;
}

#ifdef STREAMING_EFFECT_TEST_MAIN
int main(int argc, char **argv) {
  const uint32_t size = sizeof(StreamingEffectPlanV1);
  const StreamingEffectPlanV1 plans[CASES] = {
    {size, 0, 0, 0}, {size, 1, 0, 0}, {size, 0, 8, 0}, {size, 0, 0, 2}, {size, 1, 8, 2}
  };
  static uint32_t output[2*(CASES+1)*PIXELS];
  if (argc > 2 || (argc == 2 && strcmp(argv[1], "--warp"))) return 2;
  return streaming_test_dxgi_effect(plans, argc == 1, output, sizeof(output)/sizeof(*output)) != 0;
}
#else
#include "dxgi_callbacks.h"
// The runtime migration test uses a real decoded frame. Keep this dependency
// out of the standalone shader check (which has no FFmpeg libraries).
#include <libswscale/swscale.h>

// A 640x360 region in the fixture's greyscale ramp, bars and contrast edges.
// The rest of the source is not resampled to make this test image.
enum { FW=3840, FH=2160, X=1600, Y=1500, CW=640, CH=360, OW=1280, OH=720 };
typedef struct {
  ID3D11Device *dev;
  ID3D11DeviceContext *ctx;
  ID3D11Texture2D *target, *readback;
  ID3D11RenderTargetView *rt;
  VideoBlit blit;
  uint8_t rgba[CW*CH*4];
} Crop;

void streaming_test_dxgi_crop_close(void *owner) {
  Crop *p = owner;
  if (!p) return;
  if (p->ctx) ID3D11DeviceContext_ClearState(p->ctx);
  if (p->readback) ID3D11Texture2D_Release(p->readback);
  if (p->rt) ID3D11RenderTargetView_Release(p->rt);
  if (p->target) ID3D11Texture2D_Release(p->target);
  blit_close(&p->blit);
  if (p->ctx) ID3D11DeviceContext_Release(p->ctx);
  if (p->dev) ID3D11Device_Release(p->dev);
  free(p);
}

void *streaming_test_dxgi_crop_open(const uint8_t *frame, size_t bytes, int hardware, void **device) {
  int result = 0;
  Crop *p = calloc(1, sizeof(*p));
  struct SwsContext *sws = NULL;
  CHECK(p && frame && bytes == FW*FH*3/2 && device);
  // Mirror the presenter's 8-bit YUV420P BT.709 limited -> RGBA upload.
  sws = sws_getContext(CW, CH, AV_PIX_FMT_YUV420P, CW, CH, AV_PIX_FMT_RGBA,
                       SWS_BILINEAR, NULL, NULL, NULL);
  CHECK(sws);
  const int *c = sws_getCoefficients(SWS_CS_ITU709);
  CHECK(sws_setColorspaceDetails(sws, c, 0, c, 1, 0, 65536, 65536) >= 0);
  const uint8_t *u = frame + FW*FH + (Y/2)*(FW/2) + X/2;
  const uint8_t *source[] = {frame + Y*FW + X, u, u + FW*FH/4, NULL};
  const int stride[] = {FW, FW/2, FW/2, 0};
  uint8_t *dest[] = {p->rgba, NULL, NULL, NULL};
  const int pitch[] = {CW*4, 0, 0, 0};
  CHECK(sws_scale(sws, source, stride, 0, CH, dest, pitch) == CH);
  OK(D3D11CreateDevice(NULL, hardware ? D3D_DRIVER_TYPE_HARDWARE : D3D_DRIVER_TYPE_WARP,
                       NULL, 0, NULL, 0, D3D11_SDK_VERSION, &p->dev, NULL, &p->ctx));
  D3D11_TEXTURE2D_DESC d = {0};
  d.Width = OW; d.Height = OH;
  d.MipLevels = d.ArraySize = d.SampleDesc.Count = 1;
  d.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
  d.BindFlags = D3D11_BIND_RENDER_TARGET;
  OK(blit_open(&p->blit, p->dev, CW, CH, d.Format));
  OK(blit_prepare_effect(&p->blit, p->dev));
  OK(ID3D11Device_CreateTexture2D(p->dev, &d, NULL, &p->target));
  OK(ID3D11Device_CreateRenderTargetView(p->dev, (ID3D11Resource *)p->target, NULL, &p->rt));
  d.BindFlags = 0; d.Usage = D3D11_USAGE_STAGING; d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
  OK(ID3D11Device_CreateTexture2D(p->dev, &d, NULL, &p->readback));
  *device = p->dev;
done:
  sws_freeContext(sws);
  if (result) {
    fprintf(stderr, "D3D11 decoded crop failed at dxgi_effect.c:%d\n", result);
    streaming_test_dxgi_crop_close(p);
    return NULL;
  }
  return p;
}

int streaming_test_dxgi_crop_draw(void *owner, const StreamingEffectPlanV1 *plan,
                                  uint8_t *pixels, size_t bytes) {
  Crop *p = owner;
  int result = 0;
  CHECK(p && pixels && bytes == OW*OH*4);
  CHECK(blit_set_effect(&p->blit, plan) == (plan ? 1 : 0));
  OK(blit_draw(&p->blit, p->ctx, p->rt, p->rgba, CW, CH, OW, OH, 0));
  ID3D11DeviceContext_CopyResource(p->ctx, (ID3D11Resource *)p->readback, (ID3D11Resource *)p->target);
  D3D11_MAPPED_SUBRESOURCE mapped;
  OK(ID3D11DeviceContext_Map(p->ctx, (ID3D11Resource *)p->readback, 0, D3D11_MAP_READ, 0, &mapped));
  for (unsigned y = 0; y < OH; ++y)
    memcpy(pixels + y*OW*4, (const uint8_t *)mapped.pData + y*mapped.RowPitch, OW*4);
  ID3D11DeviceContext_Unmap(p->ctx, (ID3D11Resource *)p->readback, 0);
done:
  return result;
}
#endif
