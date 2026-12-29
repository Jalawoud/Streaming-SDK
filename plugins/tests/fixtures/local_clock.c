// Linux local-library filter. Refuse to open without a confined core binding.
#include "media_provider.h"
#include "plugin_api.h"
#include <stdlib.h>

static uint64_t (*clock_us)(void);
static uint64_t previous;

STREAMING_MEDIA_EXPORT int32_t streaming_bind_apis_v1(
    const char *contract, const StreamingCoreV1 *core,
    const StreamingImportV1 *imports, uint32_t count) {
    if (strcmp(contract, "video-filter/1") || !core || core->version != 1 ||
        core->size < sizeof(*core) || !core->frame_clock_us || imports || count ||
        getenv("STREAMING_LOCAL_FIXTURE_PRIVATE") || clock_us) return -1;
    clock_us = core->frame_clock_us;
    previous = clock_us();
#ifdef REFUSE_BIND
    return -1;
#else
    return previous ? 0 : -1;
#endif
}

static void *start(const StreamingOpenV1 *request) {
    return clock_us && clock_us() >= previous && request->width == 256 ? &previous : NULL;
}

static int32_t apply(void *context, uint8_t *data, size_t size, const StreamingFrameMeta *meta) {
    uint64_t now = clock_us();
    uint32_t index = meta->tags[0];
    if (context != &previous || size != 98304 || index >= 5 || now < previous ||
        !meta->decode_submit_us || now + 1000 < meta->decode_submit_us ||
        now > meta->decode_submit_us + 1000000) return -1;
    previous = now;
    for (unsigned pos = index; pos < 65536; pos += 256) data[pos] ^= 127;
    return 0;
}

static void finish(void *context) { (void)context; }

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 table = {
        .version = STREAMING_MEDIA_ABI, .size = sizeof(table),
        .id = "core.video-filter.highlight", .contract = "video-filter/1",
        .open = start, .close = finish, .filter = apply,
    };
    return &table;
}
