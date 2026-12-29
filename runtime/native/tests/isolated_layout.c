// Exercise negotiated input layouts and open flags independently of display
// capabilities. Each channel includes one selected flag and one source plane.
#include "media_provider.h"
#include <stdlib.h>

enum { W = 255, H = 253, N = W * H };
typedef struct {
    unsigned step, full, hdr, vsync, pacing;
} Layout;

static void *start(const StreamingOpenV1 *info) {
    if (!info || info->width != W || info->height != H || info->window ||
        !(info->flags & STREAMING_RENDER_RGBA) ||
        (info->flags & STREAMING_RENDER_DECODE_OUTPUT)) return NULL;
    Layout *p = calloc(1, sizeof(*p));
    if (p) {
        p->step = 1 + !!(info->format & STREAMING_FORMAT_TEN_BIT);
        p->full = !!(info->format & STREAMING_FORMAT_444);
        p->hdr = !!(info->flags & STREAMING_VIDEO_HDR);
        p->vsync = !!(info->flags & STREAMING_VIDEO_VSYNC);
        p->pacing = !!(info->flags & STREAMING_VIDEO_PACING);
    }
    return p;
}

static unsigned sample(const uint8_t *bytes, size_t i, unsigned step) {
    if (step == 1) return bytes[i];
    const unsigned n = bytes[2 * i] | (unsigned)bytes[2 * i + 1] << 8;
    // Fold low bits into the output so truncating a sample cannot pass.
    return (n >> 2) ^ ((n & 3) << 6);
}

static int32_t paint(void *context, const uint8_t *src, size_t count,
                     const StreamingFrameMeta *metadata, uint64_t id, uint32_t overlay) {
    const Layout *p = context;
    const StreamingRenderPixelsV1 *dst = (const StreamingRenderPixelsV1 *)metadata;
    const size_t chroma = p->full ? N : ((W + 1) / 2) * ((H + 1) / 2);
    if (!dst || !dst->rgba || dst->bytes != 4 * N || dst->stride != 4 * W ||
        dst->frame.decoder_output_us || id != 9 || overlay || !src ||
        count != (N + 2 * chroma) * p->step) return -1;
    for (size_t i = 0; i < N; ++i) {
        const size_t uv = p->full ? i : (i / W / 2) * ((W + 1) / 2) + i % W / 2;
        uint8_t *out = dst->rgba + 4 * i;
        out[0] = (uint8_t)(sample(src, i, p->step) ^ (255 * p->hdr));
        out[1] = (uint8_t)(sample(src, N + uv, p->step) ^ (255 * p->vsync));
        out[2] = (uint8_t)(sample(src, N + chroma + uv, p->step) ^ (255 * p->pacing));
        out[3] = 255;
    }
    return 0;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 api = {
        .version = STREAMING_MEDIA_ABI, .size = sizeof(api),
        .id = "core.video-render.layout", .contract = "video-render/1",
        .capabilities = STREAMING_RENDER_RGBA,
        .open = start, .close = free, .submit = paint
    };
    return &api;
}
