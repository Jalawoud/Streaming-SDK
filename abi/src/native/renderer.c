// Conformance fixture. The host-owned token stands in for an unused SDL window.
#include "media_provider.h"
#include "plugin_manager.h"
#include <stdlib.h>
typedef struct { uint32_t *window, *owner; } Renderer;
static void *start(const StreamingOpenV1 *info) {
    if (!info->window || info->width != 2 || info->height != 2) return NULL;
    Renderer *r = calloc(1,sizeof(*r));
    if (!r) return NULL;
    r->window = info->window;
    if (info->size >= sizeof(StreamingOwnerOpenV1)) r->owner = ((const StreamingOwnerOpenV1 *)info)->owner;
    return r;
}
static void close_renderer(void *ctx) {
    Renderer *r = ctx;
    if (r->owner) *r->owner += 1;
    *r->window += 1;
    free(r);
}
static int32_t submit(void *ctx,const uint8_t *bytes,size_t len,const StreamingFrameMeta *meta,uint64_t id,uint32_t overlay) {
    Renderer *r=ctx;
    if (len!=6 || !meta || id!=42) return -1;
    *r->window=bytes[0];
    return overlay ? 1 : 0;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 table={.version=1,.size=sizeof(table),.id="core.video-render.test",
        .contract="video-render/1",.open=start,.close=close_renderer,.submit=submit};
    return &table;
}
