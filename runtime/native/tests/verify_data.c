// An output provider that can attest to every byte from inside the default worker.
// Deliberately has no files, environment dependencies, devices or host handles.
#include "provider_extensions.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    const char *descriptor, *encoding;
    uint32_t channels, rate;
    uint64_t mask;
    size_t stride, length;
} Expected;

static const Expected examples[] = {
    {"{\"encoding\":\"pcm_f32le\",\"channels\":12,\"rate\":192000,\"frame_bytes\":48,"
     "\"speaker_mask\":4095}", "pcm_f32le", 12, 192000, 4095, 48, 196608},
    {"{\"encoding\":\"pcm_f32le\",\"channels\":300,\"rate\":768000,\"frame_bytes\":1200,"
     "\"layout\":\"object-order\"}", "pcm_f32le", 300, 768000, 0, 1200, 120000},
    {"{\"encoding\":\"test/custom\",\"attributes\":{\"scale\":[1,7]}}",
     "test/custom", 0, 0, 0, 0, 307456},
    {"{\"encoding\":\"test/large-frame\",\"frame_bytes\":307456}",
     "test/large-frame", 0, 0, 0, 307456, 307456},
};

typedef struct {
    uint32_t channels, rate;
    size_t offset, records;
    const Expected *format;
    int ended;
} Consumer;

static void *open_stream(const StreamingOpenV1 *info) {
    if (!info || info->size < sizeof(*info)) return NULL;
    Consumer *c = calloc(1, sizeof(*c));
    if (!c) return NULL;
    c->channels = info->channels;
    c->rate = info->rate;
    return c;
}

static void reset(void *p) {
    Consumer *c = p;
    *c = (Consumer){.channels=c->channels, .rate=c->rate};
}

static int32_t submit(void *p, const StreamingDataViewV1 *v) {
    Consumer *c = p;
    if (!v || v->size < sizeof(*v) || !v->encoding || !v->descriptor ||
        c->ended || v->channels != c->channels || v->rate != c->rate) return -1;
    if (v->event == STREAMING_DATA_BEGIN) {
        if (c->format || v->offset || v->record_bytes || v->bytes) return -1;
        for (size_t i = 0; i < sizeof(examples)/sizeof(*examples); ++i) {
            const Expected *e = &examples[i];
            if (strlen(e->descriptor) == v->descriptor_bytes &&
                !memcmp(v->descriptor, e->descriptor, v->descriptor_bytes)) c->format = e;
        }
    }
    const Expected *e = c->format;
    if (!e || ((e->channels > 0) != (strcmp(SLOT, "audio-output") == 0)) ||
        strcmp(v->encoding, e->encoding) || v->channels != e->channels || v->rate != e->rate ||
        v->speaker_mask != e->mask || v->frame_bytes != e->stride ||
        strlen(e->descriptor) != v->descriptor_bytes ||
        memcmp(v->descriptor, e->descriptor, v->descriptor_bytes)) return -1;
    if (v->event == STREAMING_DATA_BEGIN) return 0;
    if (v->event == STREAMING_DATA_END) {
        if (c->offset || c->records != 2 || v->bytes || v->record_bytes || v->offset) return -1;
        c->ended = 1;
        return 0;
    }
    if (v->event != STREAMING_DATA_CHUNK || c->records >= 2 || !v->data ||
        v->record_bytes != e->length || v->offset != c->offset || !v->bytes ||
        v->bytes > 65536 || v->bytes > e->length - c->offset ||
        (e->stride && e->stride <= 65536 && v->bytes % e->stride)) return -1;
    for (size_t i = 0; i < v->bytes; ++i) {
        uint8_t expected = (uint8_t)((c->offset + i) * 37 + 29 + c->records * 17);
        if (v->data[i] != expected) return -1;
    }
    c->offset += v->bytes;
    if (c->offset == e->length) {
        c->offset = 0;
        ++c->records;
    }
    return 0;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static StreamingDataOutputV1 raw;
    static StreamingAudioOutputExV2 audio;
    StreamingMediaV1 base = {.version=STREAMING_MEDIA_ABI, .id="core." SLOT ".verify",
        .contract=SLOT "/1", .open=open_stream, .close=free, .reset=reset,
        .capabilities=STREAMING_DATA_VIEW};
    if (!strcmp(SLOT, "audio-output")) {
        base.capabilities |= STREAMING_ROLE_V2;
        base.size = sizeof(audio);
        audio = (StreamingAudioOutputExV2){{base, NULL}, submit};
        return &audio.output.base;
    }
    base.size = sizeof(raw);
    raw = (StreamingDataOutputV1){base, submit};
    return &raw.base;
}
