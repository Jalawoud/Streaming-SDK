// A windowless luma monitor. The viewer owns presentation. No graphics or
// SDL library, device, network, file or explicit clock access is required.
#include "media_provider.h"
#include <stdlib.h>

typedef struct {
    uint32_t width, height;
    uint64_t previous;
    int ten, timed;
} Monitor;

static void *open_monitor(const StreamingOpenV1 *info) {
    if (!info || info->window || !(info->flags & STREAMING_RENDER_RGBA) ||
        !info->width || !info->height || info->width > 8192 || info->height > 8192 ||
        info->width * info->height > 3840 * 2160) return NULL;
    Monitor *s = calloc(1, sizeof(*s));
    if (!s) return NULL;
    s->width = info->width;
    s->height = info->height;
    s->ten = !!(info->format & STREAMING_FORMAT_TEN_BIT);
    s->timed = !!(info->flags & STREAMING_RENDER_DECODE_OUTPUT);
    return s;
}

static void reset_monitor(void *context) {
    ((Monitor *)context)->previous = 0;
}

static int32_t paint(void *context, const uint8_t *planes, size_t count,
                     const StreamingFrameMeta *metadata, uint64_t id, uint32_t overlay) {
    Monitor *s = context;
    const StreamingRenderPixelsV1 *target = (const StreamingRenderPixelsV1 *)metadata;
    const size_t n = (size_t)s->width * s->height;
    if (!planes || count < n * (1u + s->ten) || !target || !target->rgba ||
        target->stride != 4 * s->width || target->bytes != 4 * n) return -1;
    if (id && s->previous == id) return 1;
    for (size_t i = 0; i < n; ++i) {
        unsigned y = s->ten ? ((planes[i * 2] | (unsigned)planes[i * 2 + 1] << 8) >> 2)
                            : planes[i];
        uint8_t *pixel = target->rgba + 4 * i;
        pixel[0] = pixel[1] = pixel[2] = (uint8_t)y;
        pixel[3] = 255;
    }
    // Optionally mark the top row green when a decoder timestamp was
    // supplied and amber otherwise. No display time is inferred from it.
    if (overlay) {
        const int timed = s->timed && target->frame.decoder_output_us;
        for (uint32_t x = 0; x < s->width; ++x) {
            uint8_t *pixel = target->rgba + 4 * x;
            pixel[0] = timed ? 0 : 255;
            pixel[1] = timed ? 255 : 175;
            pixel[2] = 0;
        }
    }
    s->previous = id;
    return 0;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 api = {
        .version = STREAMING_MEDIA_ABI, .size = sizeof(api),
        .id = "core.video-render.pixels", .contract = "video-render/1",
        .capabilities = STREAMING_RENDER_RGBA | STREAMING_RENDER_DECODE_OUTPUT,
        .open = open_monitor, .close = free, .reset = reset_monitor, .submit = paint
    };
    return &api;
}
