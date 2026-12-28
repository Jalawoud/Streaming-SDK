// Verify that the coded frame and packet map arrive in the same decoder call.
#include "media_provider.h"
#include <stdlib.h>
#include <string.h>
static void *start(const StreamingOpenV1 *info) {
    (void)info;
    return calloc(1,1);
}
static void reset(void *ctx) { *(uint8_t *)ctx = 0; }
static int32_t send_unit(void *ctx, const uint8_t *unit, size_t len, const StreamingFrameMeta *meta,
                         uint32_t idr, const StreamingPyroPacket *map, size_t count, uint32_t critical) {
    // The language consumers also send a two-byte access unit without a map.
    // Echo a different byte for keyframes so they can verify the IDR flag.
    if (!map && !count && !critical && len == 2 && meta && meta->tags[0] == 9 && idr <= 1) {
        *(uint8_t *)ctx = unit[idr];
        return 0;
    }
    if (!idr || count != 2 || critical != 1 || len != 4 || !map ||
        map[0].size != 3 || map[0].flags != STREAMING_PYRO_RECORD_START ||
        map[1].size != 1 || map[1].flags != STREAMING_PYRO_LOST) return -1;
    *(uint8_t *)ctx = unit[2];
    return 0;
}
static int32_t receive(void *ctx, uint8_t *out, size_t len, StreamingFrameMeta *meta) {
    (void)meta;
    if (!*(uint8_t *)ctx) return 0;
    memset(out, *(uint8_t *)ctx, len);
    reset(ctx);
    return 1;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 table = {
        .version=1, .size=sizeof(table), .id="core.video-decode.test",
        .contract="video-decode/1", .open=start, .close=free, .reset=reset,
        .send=send_unit, .receive=receive,
    };
    return &table;
}
