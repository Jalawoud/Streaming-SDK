// Test responses outside the permitted classes and an incomplete table.
#include "media_provider.h"
#include <stdlib.h>

static void *configure(const StreamingOpenV1 *info) {
    if (!info || info->window) return NULL;
    const char *mode = streaming_setting(info->settings, "mode");
    if (!mode) return NULL;
    uint32_t *result = (uint32_t *)malloc(sizeof(*result));
    if (!result) return NULL;
    if (!strcmp(mode, "Adaptive")) *result = UINT32_MAX;
    else if (!strcmp(mode, "Follow viewer")) *result = 0;
    else *result = STREAMING_DECODE_HARDWARE;
    return result;
}

static uint32_t choose(void *context, uint32_t offered) {
    (void)offered;
    return *(const uint32_t *)context;
}

#ifdef MIXED_TABLE
static int32_t receive(void *context, uint8_t *image, size_t length, StreamingFrameMeta *meta) {
    (void)context;
    (void)image;
    (void)length;
    (void)meta;
    return 0;
}
#endif

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDecodePolicyV1 api = {
        .base = {.version = STREAMING_MEDIA_ABI,
#ifdef SHORT_TABLE
                 .size = sizeof(StreamingMediaV1),
#else
                 .size = sizeof(api),
#endif
                 .id = "core.video-decode.policy", .contract = "video-decode/1",
#ifdef MIXED_TABLE
                 .receive = receive,
#endif
                 .capabilities = STREAMING_DECODE_POLICY, .open = configure, .close = free},
        .choose = choose,
    };
    return &api.base;
}
