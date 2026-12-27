/* Probe the provider ABI with the SDK headers, including short and absent tails. */
#include "provider_extensions.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint32_t channels, rate;
    uint64_t frames;
    uint32_t step;
} Sink;

static void *start(const M7OpenV1 *args) {
    Sink *s = calloc(1, sizeof(*s));
    if (s) {
        s->channels = args->channels;
        s->rate = args->rate;
    }
    return s;
}

static void reset(void *ctx) { ((Sink *)ctx)->frames = 0; }

static int32_t pcm(void *ctx, const int16_t *data, uint32_t frames) {
    Sink *s = ctx;
    if (frames != 1 || s->channels != 2 || data[1] != 0x1234) return -1;
    if (data[0] == 0) return 1;
    if (data[0] != -2) return -1;
    s->frames++;
    return 0;
}

static int32_t sample(void *ctx, uint64_t now, M7AudioClockV1 *out) {
    Sink *s = ctx;
    if (now == 1) return 0;
    *out = (M7AudioClockV1){s->frames, now == 2 ? now + 1 : now, now == 3 ? 0 : s->rate, 7};
    return 1;
}

static int32_t submit(void *ctx, const M7DataViewV1 *v) {
    Sink *s = ctx;
    if (v->size != sizeof(*v) || s->channels != v->channels || s->rate != v->rate) return -1;
    if (!strcmp(v->encoding, "test/multichannel")) {
        const uint64_t total = UINT64_C(1) << 36;
        return v->channels == 12 && v->rate == 768000 && v->speaker_mask == 4095 &&
               v->frame_bytes == 64 && v->record_bytes == total && v->offset == total - 5 &&
               v->bytes == 5 && !memcmp(v->data, "final", 5) ? 0 : -1;
    }
    if (!strcmp(v->encoding, "pcm_s16le")) {
        if (v->frame_bytes != 4 || v->bytes != 4 || v->event != M7_DATA_CHUNK ||
            v->record_bytes != 4 || v->offset || v->descriptor || v->descriptor_bytes)
            return -1;
        if (!v->data[0]) return 1;
        if (memcmp(v->data, "\xfe\xff\x34\x12", 4)) return -1;
        s->frames++;
        return 0;
    }
    const char *descriptor = "{ \"key\" : 42 }";
    if (strcmp(v->encoding, "test/fmt") || v->frame_bytes != 4 ||
        v->speaker_mask != (s->channels ? 3 : 0)) return -1;
    switch (s->step) {
    case 0:
        if (v->event != M7_DATA_BEGIN || v->bytes || v->descriptor_bytes != strlen(descriptor) ||
            !v->descriptor || memcmp(v->descriptor, descriptor, v->descriptor_bytes)) return -1;
        break;
    case 1:
    case 2:
        if (v->event != M7_DATA_CHUNK || v->record_bytes != 4 ||
            v->offset != (s->step - 1) * 2 || v->bytes != 2 ||
            memcmp(v->data, &"\x00\xff\x42\x80"[v->offset], 2)) return -1;
        break;
    case 3:
        if (v->event != M7_DATA_END || v->bytes || v->offset || v->record_bytes) return -1;
        break;
    default:
        return -1;
    }
    ++s->step;
    return 0;
}

M7_MEDIA_EXPORT const M7MediaV1 *m7_get_media_v1(void) {
    static M7AudioOutputExV2 audio;
    static M7DataOutputV1 data;
    M7MediaV1 base = {.version = M7_MEDIA_ABI, .open = start, .close = free, .reset = reset};
    if (MODE == 4 || MODE == 7) {
        base.id = "core.data-output.test";
        base.contract = "data-output/1";
        base.size = sizeof(data);
        base.capabilities = M7_DATA_VIEW;
        data = (M7DataOutputV1){base, MODE == 7 ? NULL : submit};
        return &data.base;
    }
    base.id = "core.audio-output.test";
    base.contract = "audio-output/1";
    base.audio = MODE < 2 ? pcm : NULL;
    base.capabilities = (MODE == 0 || MODE == 6 ? 0 : M7_ROLE_V2) | (MODE < 2 ? 0 : M7_DATA_VIEW);
    base.size = MODE == 0 ? sizeof(base) :
        MODE == 1 || MODE == 5 ? sizeof(audio.output) : sizeof(audio);
    audio = (M7AudioOutputExV2){{base, MODE == 3 ? NULL : sample}, MODE >= 2 ? submit : NULL};
    return &audio.output.base;
}
