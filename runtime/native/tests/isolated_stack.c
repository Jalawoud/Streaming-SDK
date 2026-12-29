// Optional stackable dependency. Works alone and verifies that the core
// clock and direct dependency metadata precede support and open.
#include "media_provider.h"
#include "plugin_api.h"
#include "support_provider.h"
#include <stdlib.h>

static const StreamingSupportedV1 *behind;
static uint64_t (*frame_clock)(void);
static uint64_t when_bound;
static uint32_t present;

STREAMING_MEDIA_EXPORT int32_t streaming_bind_apis_v1(const char *contract,
    const StreamingCoreV1 *core, const StreamingImportV1 *imports, uint32_t n) {
    if (!core || !core->frame_clock_us || core->size < sizeof(*core) ||
        strcmp(contract, "video-filter/1") || n > 1) return -1;
    if (n && (strcmp(imports->source, "https://github.com/example/planar") ||
        strcmp(imports->release, "1.4.0") || imports->table || imports->name)) return -1;
    present = n;
    frame_clock = core->frame_clock_us;
    when_bound = frame_clock();
    return 0;
}

STREAMING_MEDIA_EXPORT int32_t streaming_support_v1(const char *contract,
    const StreamingSupportedV1 *next, uint32_t count) {
    if (!present || strcmp(contract, "video-filter/1") || count != 1 ||
        !next->context || !next->table || strcmp(next->contract, contract) ||
        strcmp(next->id, "core.video-filter.planar") || !next->version ||
        strcmp(next->version, "1.4.0")) return -1;
    behind = next;
    return 0;
}

static void *start(const StreamingOpenV1 *info) {
    return info && frame_clock && present == !!behind ? calloc(1, 1) : NULL;
}
static int32_t mark(void *p, uint8_t *pixels, size_t n, const StreamingFrameMeta *meta) {
    if (!p || !meta || n < 4 || !frame_clock || frame_clock() < when_bound) return -1;
    uint8_t before = pixels[0];
    pixels[1] += present ? 3 : 4;
    if (behind) {
        const StreamingMediaV1 *api = behind->table;
        if (!api->filter || api->filter(behind->context, pixels, n, meta) ||
            pixels[0] != (uint8_t)(before + 1)) return -1;
    } else {
        ++pixels[0];
    }
    pixels[2] ^= 31;
    return 0;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 api = {
        .version=1, .size=sizeof(api), .id="core.video-filter.front", .contract="video-filter/1",
        .open=start, .close=free, .filter=mark};
    return &api;
}
