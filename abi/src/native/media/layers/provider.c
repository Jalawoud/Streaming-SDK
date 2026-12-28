/* Independent video-filter/1 package for the C ABI layer tests. */
#include "provider_extensions.h"
#include <stdlib.h>

struct State {
    uint32_t frame;
    uint32_t reports;
};

static void *start(const StreamingOpenV1 *info) {
    if (info->width != 2 || info->height != 2 || info->format != 1) return NULL;
    return calloc(1, sizeof(struct State));
}

static int32_t filter(void *ctx, uint8_t *pixels, size_t len, const StreamingFrameMeta *meta) {
    if (len != 6) return -1;
    struct State *s = ctx;
    s->frame = meta->tags[0];
    pixels[0] = 43;
    pixels[1] = (uint8_t)s->reports;
    return 0;
}

static void viewport(void *ctx, StreamingViewportV1 *out) {
    out->source[2] = ((struct State *)ctx)->frame == 9 ? 1.5f : 0.5f;
}

static void submitted(void *ctx, uint32_t generated, uint32_t accepted) {
    struct State *s = ctx;
    s->reports = s->reports * 4 + generated * 2 + accepted;
}

#ifdef REDRAW
static int32_t redraw(void *ctx, uint64_t now) {
    (void)ctx;
    return now > 1 ? -1 : (int32_t)now;
}
#else
static int32_t schedule(void *ctx, const StreamingFrameMeta *meta, uint32_t interval,
                        uint32_t *offsets, uint32_t capacity) {
    (void)ctx;
    if (capacity < 2 || interval < 4) return 0;
    offsets[0] = interval / 4;
    offsets[1] = 3 * (interval / 4);
    switch (meta->tags[0]) {
    case 1: return -1;
    case 2: return (int32_t)capacity + 1;
    case 3: offsets[0] = 0; break;
    case 4: offsets[1] = offsets[0]; break;
    case 5: offsets[1] = offsets[0] - 1; break;
    case 6: offsets[1] = interval; break;
    }
    return 2;
}

#ifndef UNPAIRED
static int32_t extra(void *ctx, uint8_t *pixels, size_t len, const StreamingFrameMeta *meta,
                     uint64_t now, uint32_t index) {
    (void)ctx;
    if (len != 6 || pixels[0] != 43 || index > 1) return -1;
    pixels[0] += (uint8_t)(index + 1);
    pixels[2] = (uint8_t)now;
    pixels[3] = (uint8_t)meta->tags[0];
    if (meta->tags[0] == 7) return 0;
    return meta->tags[0] == 8 ? 2 : 1;
}
#endif
#endif

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingVideoLayerV2 provider = {
        .base = {
            .version = STREAMING_MEDIA_ABI,
#if defined(SHORT) || defined(LEGACY)
            .size = sizeof(StreamingMediaV1),
#else
            .size = sizeof(StreamingVideoLayerV2),
#endif
            .id = "core.video-filter.test",
            .contract = "video-filter/1",
#ifndef LEGACY
            .capabilities = STREAMING_ROLE_V2,
#endif
            .open = start,
            .close = free,
            .filter = filter
        },
        .viewport = viewport,
        .submitted = submitted,
#ifdef REDRAW
        .redraw = redraw,
#else
        .schedule = schedule,
#ifndef UNPAIRED
        .extra = extra,
#endif
#endif
    };
    return &provider.base;
}
