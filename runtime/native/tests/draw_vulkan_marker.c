// Isolated overlay. Paint both bands on fresh frames, expose only one
// at a time. A move that does not repaint must still reveal retained pixels.
#include "draw_provider.h"
#include <GL/gl.h>
#include <stdlib.h>

static void *start(const StreamingOpenV1 *info) {
    const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)info;
    return info->size >= sizeof(*open) && open->backend == STREAMING_DRAW_OPENGL
        ? malloc(1) : NULL;
}

static int32_t draw(void *ctx, const StreamingDrawFrameV1 *frame, StreamingLayerV1 *out) {
    if (!ctx || frame->image_count || !frame->frame || frame->colour != STREAMING_COLOUR_SRGB) return -1;
    unsigned id = frame->frame->tags[0];
    if (!!frame->fresh != (id == 1 || id == 5)) return -1;
    *out = (StreamingLayerV1){.size = sizeof(*out), .flags = STREAMING_LAYER_POINTER,
        .area = {.25f, id == 1 || id == 5 ? .125f : .625f, .5f, .25f}};
    if (id == 4) out->area[2] = 0;
    if (!frame->fresh) return 0;
    int w = (int)frame->width, h = (int)frame->height;
    glEnable(GL_SCISSOR_TEST);
    for (unsigned i = 0; i < 2; ++i) {
        glScissor(w / 4, (i ? 1 : 5) * h / 8, w / 2, h / 4);
        glClearColor(i ? 0 : 1, i ? 1 : 0, id == 5, 1);
        glClear(GL_COLOR_BUFFER_BIT);
    }
    glDisable(GL_SCISSOR_TEST);
    return glGetError() == GL_NO_ERROR ? 1 : -1;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDrawMediaV1 api = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(api),
            .id = "core.video-draw.marker", .contract = "video-draw/1",
            .open = start, .close = free},
        .layer = draw,
    };
    return &api.base;
}
