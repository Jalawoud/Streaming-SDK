// The broker owns the filename. This local worker learns only snapshot bytes.
#include "media_provider.h"
#include "sampled_overlay.h"

static uint8_t current;
static uint8_t calls;

static void *open_filter(const StreamingOpenV1 *request) {
    return request->width == 256 && request->height == 256 ? &current : NULL;
}

STREAMING_MEDIA_EXPORT int streaming_filter_data_v1(
    void *instance, const uint8_t *bytes, size_t length) {
    ++calls;
    if (instance != &current || !length || length > 128 * 1024 ||
        !bytes[0] || bytes[length - 1] != bytes[0]) return -1;
    current = bytes[0];
    return 0;
}

static int32_t filter(void *instance, uint8_t *data, size_t size, const StreamingFrameMeta *meta) {
    if (instance != &current || size != 98304 || !meta) return -1;
    data[0] = current;
    data[1] = calls;
    return 0;
}

static void close_filter(void *instance) { (void)instance; }

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 api = {
        .version = STREAMING_MEDIA_ABI, .size = sizeof(api),
        .id = "core.video-filter.data", .contract = "video-filter/1",
        .open = open_filter, .filter = filter, .close = close_filter,
    };
    return &api;
}
