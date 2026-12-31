// Compiled three ways. Each image advertises only its own sampled interface.
#include "media_provider.h"
#include "sampled_overlay.h"

#if KIND == 1
#define ID "core.video-filter.badge"
#elif KIND == 2
#define ID "core.video-filter.luma"
#elif KIND == 3
#define ID "core.video-filter.color"
#else
#error unknown sampled fixture
#endif

static char token;
static void *open_filter(const StreamingOpenV1 *request) {
    return request->width == 256 && request->height == 256 ? &token : NULL;
}
static void close_filter(void *instance) { (void)instance; }
static int32_t filter(void *instance, uint8_t *data, size_t size, const StreamingFrameMeta *meta) {
    if (instance != &token || size != 98304 || !meta) return -1;
    data[KIND - 1] = KIND;
    return 0;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 api = {
        .version = STREAMING_MEDIA_ABI, .size = sizeof(api), .id = ID, .contract = "video-filter/1",
        .open = open_filter, .filter = filter, .close = close_filter,
    };
    return &api;
}

#if KIND == 1
STREAMING_MEDIA_EXPORT int streaming_luma_overlay_v1(
    void *instance, const uint8_t *y, size_t size, uint32_t *out, size_t words) {
    if (instance != &token || size != 65536 || words != 4 + 512 * 128) return -1;
    out[0] = out[1] = 0;
    out[2] = out[3] = 1;
    out[4] = 0xffaa0000 | y[0];
    return 0;
}
#elif KIND == 2
STREAMING_MEDIA_EXPORT int streaming_luma_overlay_v2(
    void *instance, const uint8_t *y, size_t size, uint32_t *out, size_t words) {
    if (instance != &token || size != 65536 || words != 1 + STREAMING_OVERLAY_RECTS * 6) return -1;
    out[0] = y[0] == 97 ? STREAMING_OVERLAY_RECTS + 1 : 1;
    out[1] = out[3] = out[4] = 1;
    out[5] = 0xffbb0000 | y[0];
    return 0;
}
#else
STREAMING_MEDIA_EXPORT int streaming_yuv_overlay_v1(
    void *instance, const uint8_t *src, size_t size, uint32_t flags, uint32_t *out, size_t words) {
    if (instance != &token || size != 98304 || words != 1 + STREAMING_OVERLAY_RECTS * 6 ||
        src[65536] != 44 || src[81920] != 166 || flags != STREAMING_SAMPLE_FULL_RANGE) return -1;
    if (src[0] == 98) return 0;  // Empty reply explicitly clears this layer.
    out[0] = 1;
    out[1] = 2;
    out[3] = out[4] = 1;
    out[5] = 0xffcc0000 | src[0];
    return 0;
}
#endif
