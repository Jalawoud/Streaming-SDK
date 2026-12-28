// Device-free ffmpeg-decoder/1 and deliberately invalid HUD edits for ABI tests.
#include "../../../client/include/frame_timing.h"
#include "../../../client/include/pyro/packets.h"
#include "../../../modules/client/hud_provider.h"
#include <stdlib.h>
#include <string.h>

static uint64_t (*now_us)(void);
static int initializations, live;
void ml_decoder_init_v1(uint64_t (*clock)(void)) {
    ++initializations;
    now_us = clock;
}

typedef struct {
    StreamingFrameMeta meta;
    int pending, pyro;
    uint64_t frames;
    const char *failure;
} Decoder;

void *ml_decoder_open(const char *path, int hardware, int fmt, unsigned w, unsigned h) {
    if (path || hardware || initializations != 1 || live || w != 3 || h != 3) return NULL;
    Decoder *d = calloc(1, sizeof(*d));
    if (d) {
        d->pyro = fmt == 0x10000;
        live = 1;
    }
    return d;
}
void ml_decoder_close(void *p) { free(p); live = 0; }
void ml_decoder_reset(void *p) { ((Decoder *)p)->pending = 0; ((Decoder *)p)->failure = NULL; }
void ml_decoder_surface_counts(const void *p, uint64_t *a, uint64_t *b) {
    *a = *b = ((const Decoder *)p)->frames;
}
const char *ml_decoder_last_failure(void *p) { return ((Decoder *)p)->failure; }
int ml_decoder_send(void *p, const uint8_t *data, int len, const StreamingFrameMeta *meta) {
    Decoder *d = p;
    if (len != 2 || !data[0] || data[1] != 0) return -4;
    d->pending = data[0];
    d->meta = *meta;
    d->meta.decode_submit_us = now_us();
    return 0;
}
int ml_decoder_receive(void *p, uint8_t *data, int len, StreamingFrameMeta *meta,
                       const StreamingPyroPacket *packets, size_t count, uint32_t critical) {
    Decoder *d = p;
    if (!d->pending) return 0;
    int first = d->pending;
    d->pending = 0;
    if (len != 17 || (d->pyro && (count != 1 || packets[0].flags != STREAMING_PYRO_RECORD_START ||
                                  packets[0].size != 2 || critical != 1))) return -8;
    *meta = d->meta;
    if (first == 2) {
        d->failure = "missing\npacket";
        return -2;
    }
    if (first == 3) return len - 1;
    ++d->frames;
    memset(data, first, len);
    return len;
}

size_t ml_hud_layout_v1(uint8_t *out, size_t len) {
    const char layout[] = "{\"contract\":\"stats-layout/1\",\"scale_percent\":130,\"rows\":[\"stream_stats\"]}";
    if (len < sizeof layout - 1) return 0;
    memcpy(out, layout, sizeof layout - 1);
    return sizeof layout - 1;
}
int32_t ml_hud_format_v1(const void *sample, void *content) {
    static int calls;
    (void)sample;
    StreamingHudContentV1 *edit = content;
    strcpy(edit->policy, "partially changed");
    strcpy(edit->text[0], calls++ ? "unexpected second invocation" : "line\nbreak");
    return 1;
}

#include "../../../client/qt/launcher_input.h"
static void *start(void) { return &live; }
static int32_t duplicate(void *ctx, StreamingPadReport report, void *user) {
    (void)ctx;
    report(user, 1, STREAMING_PAD_STANDARD, 0);
    report(user, 1, STREAMING_PAD_STANDARD, 1);
    return 1;
}
static void pause_pad(void *ctx, uint32_t playback) { (void)ctx; (void)playback; }
static void finish(void *ctx) { (void)ctx; }
static uint32_t invalid_action(uint32_t family, uint32_t pressed) {
    (void)family;
    (void)pressed;
    return 3;
}
const StreamingLauncherInputV1 *streaming_launcher_input_v1(void) {
    static const StreamingLauncherInputV1 api = {
        1, sizeof(StreamingLauncherInputV1), start, duplicate, pause_pad, finish, invalid_action
    };
    return &api;
}
