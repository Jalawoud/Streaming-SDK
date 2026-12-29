// Valid legacy renderer tables that require a graphics window. The
// isolated inspect step must refuse them before open gets a host handle.
#include "media_provider.h"
#include <string.h>
#ifdef TEST_VULKAN
#define NAME "vk"
#define FLAG STREAMING_WINDOW_VULKAN
#else
#define NAME "gl"
#define FLAG STREAMING_WINDOW_OPENGL
#endif

static void *start(const StreamingOpenV1 *v) { return v->window; }
static void stop(void *p) { (void)p; }
static int32_t submit(void *p, const uint8_t *yuv, size_t len, const StreamingFrameMeta *m,
                      uint64_t id, uint32_t overlay) {
    return p && yuv && len && m && id && overlay < 2 ? 0 : -1;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingMediaV1 renderer = {
        .version=1, .size=sizeof(renderer), .id="core.video-render." NAME,
        .contract="video-render/1", .capabilities=FLAG, .open=start,
        .close=stop, .submit=submit};
    return !strcmp(contract, renderer.contract) ? &renderer : NULL;
}
