// Test-only, separately isolated observer. This layer explicitly requests
// picture pixels. The plan provider receives no such access. Return four
// measured RGB10 codes in the transparent layer's normalized bounds.
#include "draw_provider.h"
#include <GL/gl.h>
#include <stdlib.h>

enum { SIDE = 256 };
static void *start(const StreamingOpenV1 *info) {
    const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)info;
    if (info->size < sizeof(*open) || open->backend != STREAMING_DRAW_OPENGL ||
        info->width != info->height || (info->width != SIDE && info->width != SIDE/2)) return NULL;
    return calloc(SIDE*SIDE, sizeof(uint32_t));
}

static int32_t observe(void *context, const StreamingDrawFrameV1 *frame, StreamingLayerV1 *layer) {
    const StreamingImageV1 *picture = streaming_find_image(frame, STREAMING_IMAGE_PICTURE, NULL);
    if (!picture || !picture->view || picture->width != SIDE || picture->height != SIDE ||
        frame->colour != STREAMING_COLOUR_SRGB || !frame->frame ||
        picture->colour != (frame->frame->tags[3] ? STREAMING_COLOUR_PQ_BT2020 : STREAMING_COLOUR_SRGB))
        return -1;
    const GLuint texture = (GLuint)(uintptr_t)picture->view;
    glBindTexture(GL_TEXTURE_2D, texture);
    glGetTexImage(GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_INT_2_10_10_10_REV, context);
    glBindTexture(GL_TEXTURE_2D, 0);
    if (glGetError() != GL_NO_ERROR) return -1;
    const uint32_t *pixels = context;
    unsigned low = 1023, high = 0;
    for (unsigned y = 0; y < 4; ++y) for (unsigned x = 180; x < 184; ++x) {
        const unsigned sample = pixels[y*SIDE + x] & 1023;
        if (sample < low) low = sample;
        if (sample > high) high = sample;
    }
    *layer = (StreamingLayerV1){.size = sizeof(*layer), .flags = STREAMING_LAYER_POINTER,
        .area = {low/1024.f, high/1024.f, (pixels[14]&1023)/1024.f, (pixels[17]&1023)/1024.f}};
    return 1;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDrawMediaV1 api = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(api),
            .id = "core.video-draw.probe", .contract = "video-draw/1",
            .capabilities = STREAMING_DRAW_PICTURE, .open = start, .close = free},
        .layer = observe,
    };
    return &api.base;
}
