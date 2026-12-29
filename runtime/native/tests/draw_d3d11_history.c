// Same independent DLL in both modes. The source has no D3D imports and
// works on a noninteractive station. Its sibling requires actual D3D11.
#define COBJMACROS
#include <d3d11.h>
#include "draw_provider.h"
#include <stdlib.h>

enum { SIDE = 64 };
static int valid(const StreamingOpenV1 *info) {
    return info && info->size >= sizeof(StreamingDrawOpenV1) && !info->window &&
           info->width == SIDE && info->height == SIDE;
}
static void *start(const StreamingOpenV1 *info) {
    const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)info;
    return valid(info) && open->backend == STREAMING_DRAW_D3D11 ? open->device : NULL;
}
static void finish(void *context) { (void)context; }
static void viewport(void *p, StreamingViewportV1 *out) {
    (void)p;
    out->source[0] = out->source[1] = .25f;
    out->source[2] = out->source[3] = .5f;
}
static int32_t redraw(void *p, uint64_t now_us) {
    (void)p;
    return now_us == 33334;
}

typedef struct {
    uint32_t backend, pixels[SIDE * SIDE];
    ID3D11ShaderResourceView *view;
} Source;
static void source_close(void *p) {
    Source *src = p;
    if (src->view) ID3D11ShaderResourceView_Release(src->view);
    free(src);
}
static void *source_open(const StreamingOpenV1 *info) {
    const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)info;
    if (!valid(info)) return NULL;
    if (open->backend == STREAMING_DRAW_PIXELS) {
        if (open->device) return NULL;
    } else if (!start(info)) return NULL;
    Source *src = calloc(1, sizeof(*src));
    if (src) {
        src->backend = open->backend;
        memset(src->pixels, 255, sizeof(src->pixels));
        if (open->device) {
            ID3D11Device *dev = open->device;
            ID3D11Texture2D *texture = NULL;
            D3D11_TEXTURE2D_DESC desc = {.Width=SIDE, .Height=SIDE, .MipLevels=1, .ArraySize=1,
                .Format=DXGI_FORMAT_R8G8B8A8_UNORM, .SampleDesc={1,0},
                .Usage=D3D11_USAGE_IMMUTABLE, .BindFlags=D3D11_BIND_SHADER_RESOURCE};
            D3D11_SUBRESOURCE_DATA init = {.pSysMem=src->pixels, .SysMemPitch=4*SIDE};
            HRESULT hr = ID3D11Device_CreateTexture2D(dev, &desc, &init, &texture);
            if (SUCCEEDED(hr)) {
                hr = ID3D11Device_CreateShaderResourceView(dev, (ID3D11Resource *)texture, NULL, &src->view);
                ID3D11Texture2D_Release(texture);
            }
            if (FAILED(hr)) { source_close(src); return NULL; }
        }
    }
    return src;
}
static int32_t read_image(void *p, uint64_t now, StreamingSourceImageV1 *out) {
    const Source *src = p;
    if (!out || out->size < sizeof(*out)) return -1;
    *out = (StreamingSourceImageV1){sizeof(*out), SIDE, SIDE, STREAMING_SOURCE_RGBA8,
        4 * SIDE, (const uint8_t *)src->pixels, NULL, src->backend};
    // The first probe exercises the private SRV. Subsequent compositor
    // callbacks supply the same white pixels through the row interface.
    if (now == 1 && src->view) {
        out->pixels = NULL;
        out->stride = 0;
        out->view = src->view;
    }
    return 1;
}

static int32_t copy(void *p, const StreamingDrawFrameV1 *frame, int layer) {
    const StreamingImageV1 *picture = streaming_find_image(frame, STREAMING_IMAGE_PICTURE, NULL);
    const StreamingImageV1 *prior = streaming_find_image(frame, STREAMING_IMAGE_PREVIOUS, NULL);
    const StreamingImageV1 *src = streaming_find_image(frame, STREAMING_IMAGE_SOURCE, "core.video-source.dxhistory");
    const uint32_t colour = frame->frame->tags[3] ? STREAMING_COLOUR_PQ_BT2020 : STREAMING_COLOUR_SRGB;
    if (!frame->target || !frame->context || !picture || !picture->texture || !picture->view ||
        picture->colour != colour || picture->id != frame->id || picture->name ||
        !src || !src->texture || !src->view || src->colour != STREAMING_COLOUR_SRGB ||
        src->width != SIDE || src->height != SIDE || src->id != STREAMING_DRAW_D3D11 ||
        frame->colour != (layer ? STREAMING_COLOUR_SRGB : colour)) return -1;
    if (layer || frame->id == 1 || frame->id == 5) {
        if (prior) return -1;
    } else if (!prior || !prior->texture || !prior->view || prior->colour != colour ||
               prior->id != (frame->id == 2 ? 1u : 2u)) return -1;
    const StreamingImageV1 *image = layer ? src : prior ? prior : picture;
    ID3D11DeviceContext *ctx = frame->context;
    ID3D11Device *device = NULL;
    ID3D11DeviceContext_GetDevice(ctx, &device);
    if (!device) return -1;
    ID3D11Device_Release(device);
    if (device != p) return -1;
    ID3D11Resource *target = NULL;
    ID3D11RenderTargetView_GetResource((ID3D11RenderTargetView *)frame->target, &target);
    if (!target) return -1;
    ID3D11DeviceContext_OMSetRenderTargets(ctx, 0, NULL, NULL);
    ID3D11DeviceContext_CopyResource(ctx, target, (ID3D11Resource *)image->texture);
    ID3D11Resource_Release(target);
    return 1;
}
static int32_t effect(void *p, const StreamingDrawFrameV1 *frame) {
    return copy(p, frame, 0);
}
static int32_t layer(void *p, const StreamingDrawFrameV1 *frame, StreamingLayerV1 *out) {
    static const uint32_t flags[] = {STREAMING_LAYER_BACK, STREAMING_LAYER_CURSOR,
        STREAMING_LAYER_POINTER, STREAMING_LAYER_FOCUS, STREAMING_LAYER_POINTER | STREAMING_LAYER_FOCUS};
    if (frame->id < 1 || frame->id > 5 || !out || out->size != sizeof(*out)) return -1;
    *out = (StreamingLayerV1){sizeof(*out), flags[frame->id - 1], {.5f, 0, .5f, 1}};
    return copy(p, frame, 1);
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingDrawMediaV1 draw = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(draw), .id = "core.video-draw.dxhistory",
            .contract = "video-draw/1", .capabilities = STREAMING_DRAW_PICTURE | STREAMING_DRAW_PREVIOUS,
            .open = start, .close = finish},
        .effect = effect, .layer = layer, .viewport = viewport, .redraw = redraw,
    };
    static const StreamingSourceMediaV1 src = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(src), .id = "core.video-source.dxhistory",
            .contract = "video-source/1", .open = source_open, .close = source_close},
        .read = read_image,
    };
    if (!strcmp(contract, src.base.contract)) return &src.base;
    if (!strcmp(contract, draw.base.contract)) return &draw.base;
    return NULL;
}
