// A viewer's existing crop state, lent to its linked video-draw provider.
#include "draw_provider.h"

typedef struct {
    float crop[4];
    unsigned opens, draws, closes;
} View;

static const char view_binding[] =
    "{\"contract\":\"video-draw/1\",\"id\":\"core.video-draw.viewer\","
    "\"name\":\"Viewer crop\",\"version\":\"1.0.0\",\"claims\":[\"picture.view\"]}";

static void *open_view(const StreamingOpenV1 *info) {
    if (info->size < sizeof(StreamingOwnerOpenV1)) return NULL;
    const StreamingOwnerOpenV1 *request = (const StreamingOwnerOpenV1 *)info;
    View *view = request->owner;
    if (!view || !request->device || !request->detail) return NULL;
    ++view->opens;
    return view;
}

static void viewport(void *ctx, StreamingViewportV1 *out) {
    View *view = ctx;
    memcpy(out->source, view->crop, sizeof(view->crop));
    ++view->draws;
}

static void close_view(void *ctx) {
    View *view = ctx;
    ++view->closes;
}

static const StreamingMediaV1 *view_table(void) {
    static const StreamingDrawMediaV1 table = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(table),
                 .id = "core.video-draw.viewer", .contract = "video-draw/1",
                 .open = open_view, .close = close_view},
        .viewport = viewport,
    };
    return &table.base;
}
