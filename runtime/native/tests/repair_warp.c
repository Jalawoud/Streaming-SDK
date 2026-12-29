// Trusted offscreen test presenter. This module stays in the test process.
// The policy DLL never receives a device, target, pixel buffer or shader.
#define COBJMACROS
#include <d3d11.h>
#include <d3dcompiler.h>
#include <stdio.h>
#include "repair_provider.h"

enum { W = 256, H = 256 };
static ID3D11Device *device;
static ID3D11DeviceContext *ctx;
static ID3D11Texture2D *back, *staging;
static ID3D11RenderTargetView *target;
static ID3D11VertexShader *vertex;
static ID3D11SamplerState *sampler;
static uint32_t pixels[W * H];

#define CHECK(v) do { if (!(v)) return __LINE__; } while (0)
static uint32_t pattern(int x, int y) {
    unsigned n = (unsigned)(x + y * 1021) * 2654435761u;
    return 0xff000000u | ((75 + ((n >> 24) ^ (n >> 16)) % 87) * 0x10101u);
}
static int prepare(void) {
    CHECK(SUCCEEDED(D3D11CreateDevice(NULL, D3D_DRIVER_TYPE_WARP, NULL, 0, NULL, 0,
                                      D3D11_SDK_VERSION, &device, NULL, &ctx)));
    D3D11_TEXTURE2D_DESC d = {.Width=W, .Height=H, .MipLevels=1, .ArraySize=1,
        .Format=DXGI_FORMAT_R8G8B8A8_UNORM, .SampleDesc={1,0}, .BindFlags=D3D11_BIND_RENDER_TARGET};
    CHECK(SUCCEEDED(ID3D11Device_CreateTexture2D(device, &d, NULL, &back)));
    CHECK(SUCCEEDED(ID3D11Device_CreateRenderTargetView(device, (ID3D11Resource *)back, NULL, &target)));
    d.Usage = D3D11_USAGE_STAGING;
    d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    d.BindFlags = 0;
    CHECK(SUCCEEDED(ID3D11Device_CreateTexture2D(device, &d, NULL, &staging)));
    static const char vs[] = "float4 main(uint id:SV_VertexID):SV_Position {return float4("
        "float2((id<<1)&2,id&2)*float2(2,-2)+float2(-1,1),0,1);}";
    ID3DBlob *code;
    CHECK(SUCCEEDED(D3DCompile(vs, sizeof(vs)-1, NULL, NULL, NULL, "main", "vs_5_0", 0, 0, &code, NULL)));
    HRESULT hr = ID3D11Device_CreateVertexShader(device, ID3D10Blob_GetBufferPointer(code),
        ID3D10Blob_GetBufferSize(code), NULL, &vertex);
    ID3D10Blob_Release(code);
    CHECK(SUCCEEDED(hr));
    ID3D11DeviceContext_VSSetShader(ctx, vertex, NULL, 0);
    ID3D11DeviceContext_IASetPrimitiveTopology(ctx, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    D3D11_SAMPLER_DESC sd = {.Filter=D3D11_FILTER_MIN_MAG_MIP_LINEAR, .AddressU=D3D11_TEXTURE_ADDRESS_CLAMP,
        .AddressV=D3D11_TEXTURE_ADDRESS_CLAMP, .AddressW=D3D11_TEXTURE_ADDRESS_CLAMP,
        .ComparisonFunc=D3D11_COMPARISON_NEVER, .MaxAnisotropy=1};
    CHECK(SUCCEEDED(ID3D11Device_CreateSamplerState(device, &sd, &sampler)));
    ID3D11DeviceContext_PSSetSamplers(ctx, 0, 1, &sampler);
    return 0;
}
static void cleanup(void) {
    if (ctx) ID3D11DeviceContext_ClearState(ctx);
    if (sampler) ID3D11SamplerState_Release(sampler);
    if (vertex) ID3D11VertexShader_Release(vertex);
    if (target) ID3D11RenderTargetView_Release(target);
    if (staging) ID3D11Texture2D_Release(staging);
    if (back) ID3D11Texture2D_Release(back);
    if (ctx) ID3D11DeviceContext_Release(ctx);
    if (device) ID3D11Device_Release(device);
}
static int run(void *p, StreamingRepairFn repair, int isolated) {
    for (unsigned i = 1; i <= 4; ++i) {
        uint64_t now = i * 16667;
        StreamingFrameMeta m = {.tags={i, i*1500, 1, 0}, .receive_us=now-300, .reassembled_us=now-200,
            .decode_submit_us=now-150, .capture_host_us=8877, .modeled_lead_us=123};
        StreamingVulkanRepairScheduleV1 s = {.base={.decoded_us=now-100, .refresh_us=8000}};
        StreamingDxgiRepairFrameV1 f = {.base={.size=sizeof(f), .epoch=1, .id=i, .frame=&m,
            .previous_target_us=now-14667, .now_us=now, .schedule=&s.base}, .overlap_us=17};
        if (isolated) {
            for (int j = 0; j < W*H; ++j) pixels[j] = pattern(j%W - (i == 1 ? 0 : 8), j/W);
            ID3D11DeviceContext_UpdateSubresource(ctx, (ID3D11Resource *)back, 0, NULL, pixels, W*4, 0);
            f.base.context = ctx;
            f.base.back = back;
            f.base.target = target;
        }
        uint32_t phase = 0;
        int code = repair(p, &f.base, &phase);
        if (i == 4) {
            if (isolated) CHECK(code < 0 && !phase && !s.base.target_us && !s.base.source_period_us);
            else CHECK(code == 1 && s.base.target_us == now + 40000);
            break;
        }
        CHECK(s.base.target_us == now + 2000 && s.base.source_period_us == 16667);
        CHECK(code == (i > 1) && phase == (i > 1 ? i*1500-375 : 0));
        if (!isolated || i != 2) continue;
        ID3D11DeviceContext_OMSetRenderTargets(ctx, 0, NULL, NULL);
        ID3D11DeviceContext_CopyResource(ctx, (ID3D11Resource *)staging, (ID3D11Resource *)back);
        D3D11_MAPPED_SUBRESOURCE mapped;
        CHECK(SUCCEEDED(ID3D11DeviceContext_Map(ctx, (ID3D11Resource *)staging, 0, D3D11_MAP_READ, 0, &mapped)));
        unsigned exact = 0, count = 0;
        for (int y = 16; y < H-16; ++y) for (int x = 16; x < W-16; ++x) {
            uint32_t v = *(uint32_t *)((uint8_t *)mapped.pData + y*mapped.RowPitch+x*4);
            exact += (v & 255u) == (pattern(x-6, y) & 255u);
            ++count;
        }
        ID3D11DeviceContext_Unmap(ctx, (ID3D11Resource *)staging, 0);
        fprintf(stderr, "WARP isolated repair at phase 0.75, %u/%u interior pixels exact\n", exact, count);
        CHECK(exact > count*95/100);
    }
    return 0;
}
typedef struct {
    void *device;
    int (*run)(void *, StreamingRepairFn, int);
    void (*cleanup)(void);
} Driver;
STREAMING_MEDIA_EXPORT int repair_driver(Driver *driver, int isolated) {
    if (isolated) {
        int error = prepare();
        if (error) { cleanup(); return error; }
    }
    *driver = (Driver){device, run, cleanup};
    return 0;
}
