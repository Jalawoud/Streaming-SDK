// A self-contained video-decode/1 -> video-filter/1 -> video-render/1 test.
// Each synthetic unit has a fixture IDR marker followed by a single luma byte.
#include "media_provider.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    StreamingFrameMeta frame;
    uint8_t code;
    int pending;
    uint32_t count;
    size_t y, bytes;
    int ten, hdr;
} State;

static void *start(const StreamingOpenV1 *info) {
    const char *format = getenv("STREAMING_EXPECT_FORMAT"), *hdr = getenv("STREAMING_EXPECT_HDR");
    if (!info || info->width != 256 || info->height != 256 || !format || !hdr ||
        info->format != strtoul(format, NULL, 0) ||
        !!(info->flags & STREAMING_VIDEO_HDR) != (hdr[0] == '1'))
        return NULL;
    State *s = calloc(1, sizeof(*s));
    if (!s) return NULL;
    s->ten = !!(info->format & STREAMING_FORMAT_TEN_BIT);
    s->hdr = !!(info->flags & STREAMING_VIDEO_HDR);
    s->y = info->width * info->height * (s->ten ? 2 : 1);
    s->bytes = info->format & STREAMING_FORMAT_444 ? s->y * 3 : s->y * 3 / 2;
    return s;
}
static void reset(void *p) { ((State *)p)->pending = 0; }
static int32_t packet(void *p, const uint8_t *bytes, size_t n, const StreamingFrameMeta *m,
                      uint32_t idr, const StreamingPyroPacket *map, size_t count, uint32_t critical) {
    (void)map;
    State *s = p;
    if (n != 5 || !idr || !m || count || critical || s->pending) return -1;
    s->frame = *m;
    s->code = bytes[4];
    s->pending = 1;
    return 0;
}
static int32_t receive(void *p, uint8_t *bytes, size_t len, StreamingFrameMeta *m) {
    State *s = p;
    if (!s->pending) return 0;
    if (len != s->bytes) return -1;
    if (s->ten) {
        for (size_t i = 0; i < len; i += 2) {
            unsigned code = i < s->y ? s->code * 4 : 512;
            bytes[i] = (uint8_t)code;
            bytes[i+1] = (uint8_t)(code >> 8);
        }
    } else {
        memset(bytes, s->code, s->y);
        memset(bytes + s->y, 128, len - s->y);
    }
    *m = s->frame;
    s->pending = 0;
    return 1;
}
static int32_t filter(void *p, uint8_t *bytes, size_t len, const StreamingFrameMeta *m) {
    State *s = p;
    if (len != s->bytes || !m->decode_submit_us || m->tags[3] != (uint32_t)s->hdr) return -1;
    ++bytes[0];
    return 0;
}
static int32_t submit(void *p, const uint8_t *bytes, size_t len, const StreamingFrameMeta *m,
                      uint64_t id, uint32_t overlay) {
    State *s = p;
    (void)overlay;
    if (len != s->bytes || m->tags[0] != s->count || id != s->count + 1 ||
        bytes[0] != (16 + s->count) * (s->ten ? 4 : 1) + 1 ||
        bytes[len-1] != (s->ten ? 2 : 128)) return -1;
    s->count++;
    return 0;
}
#define PROVIDER(slot) .version=STREAMING_MEDIA_ABI, .size=sizeof(StreamingMediaV1), \
    .contract=slot "/1", .id="core." slot ".planar", .open=start, .close=free, .reset=reset
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingMediaV1 decode = {PROVIDER("video-decode"), .send=packet, .receive=receive};
    static const StreamingMediaV1 effect = {PROVIDER("video-filter"), .filter=filter};
    static const StreamingMediaV1 render = {PROVIDER("video-render"), .submit=submit};
    if (!strcmp(contract, decode.contract)) return &decode;
    if (!strcmp(contract, effect.contract)) return &effect;
    if (!strcmp(contract, render.contract)) return &render;
    return NULL;
}
