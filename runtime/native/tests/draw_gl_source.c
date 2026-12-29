// One private texture with distinct top and bottom rows. The presenter
// must receive a checked pixel copy rather than a worker texture name.
#include "draw_quad.h"

static void *start(const StreamingOpenV1 *info) {
    DrawDevice *device = lent_device(info);
    const uint32_t image[] = {0xff00c000, 0xff00c000, 0xffc00000, 0xffc00000};
    return device && !info->window ? quad_upload(device, image, 2, 2) : NULL;
}

static int32_t sample(void *view, uint64_t now, StreamingSourceImageV1 *out) {
    (void)now;
    *out = (StreamingSourceImageV1){.size = sizeof(*out), .width = 2, .height = 2,
                                  .id = 101, .view = view};
    return 1;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingSourceMediaV1 source = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(source), .id = "core.video-source.profile",
                 .contract = "video-source/1", .open = start, .close = quad_release},
        .read = sample,
    };
    return &source.base;
}
