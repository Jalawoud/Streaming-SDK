/* Independent controller-source tables, built against the public C headers. */
#include "provider_extensions.h"
#include <math.h>
#include <stdlib.h>
#include <string.h>

typedef struct { unsigned polls, effects; } State;

static void *start(const StreamingOpenV1 *info) {
    return info->size >= sizeof(*info) ? calloc(1, sizeof(State)) : NULL;
}

static int32_t poll(void *ctx, StreamingControllerV1 *pads, uint32_t n) {
    State *s = ctx;
    if (n < 3) return -1;
    if (++s->polls == 3) return (int32_t)n + 1;
    pads[0].family = 4;
    pads[0].state.ry = -99;
    pads[1].family = 2;
    return 3;
}

static int32_t battery(void *ctx, uint8_t *state, uint8_t *percent) {
    *state = ((State *)ctx)->polls == 2 ? 6 : 3;
    *percent = 255;
    return 1;
}

static int32_t attached(void *ctx, uint8_t i) {
    if (i == 1) return 1;
    return i == 2 && ((State *)ctx)->polls != 2 ? 0 : -1;
}

static int32_t battery_at(void *ctx, uint8_t i, uint8_t *state, uint8_t *percent) {
    if (i != 1) return -1;
    *state = 2;
    *percent = ((State *)ctx)->polls == 2 ? 101 : 77;
    return 1;
}

static int32_t details(void *ctx, StreamingPadDetailsV2 *d) {
    State *s = ctx;
    d->device = 42;
    d->buttons = s->effects;
    d->capabilities = 0xc93a;
    d->fingers = 3;
    d->contact[1][2] = 0.25f;
    d->motion = 1;
    d->sensor[0][0] = s->polls == 2 ? NAN : -0.5f;
    return 1;
}

static int32_t surface(void *ctx, uint8_t i, StreamingSurfaceV1 *s) {
    if (i != 1) return 0;
    s->fingers = 1;
    s->contact[0][0] = ((State *)ctx)->polls == 2 ? 1.5f : 0.75f;
    return 1;
}

static int32_t attributes(void *ctx, uint8_t i, uint8_t *out, uint32_t n) {
    (void)ctx;
    if (i || n != 76) return 0;
    out[75] = 13;
    return 76;
}

static void feedback(void *ctx, const StreamingFeedbackV1 *e) {
    if (e->kind == STREAMING_FEEDBACK_RESET ||
        (e->kind == STREAMING_MOTORS && e->low == 7 && e->high == 8) ||
        (e->kind == STREAMING_TRIGGERS && e->high == 42) ||
        (e->kind == STREAMING_LOCAL_MOTORS && e->duration_ms == 250) ||
        (e->kind == STREAMING_MOTION_RATE && e->low == 2 && e->high == 120) ||
        (LEVEL == 2 && e->kind == STREAMING_WAVEFORM && e->sequence == 9 &&
         e->bytes == 960 && e->data[959] == 3) ||
        (LEVEL == 2 && e->kind == STREAMING_DEVICE_REPORT && e->bytes == 1 && e->data[0] == 3))
        ((State *)ctx)->effects |= 1u << e->kind;
}

static void payload(void *ctx, uint32_t kind, uint32_t sequence, const StreamingDataViewV1 *v) {
    if (v->size < sizeof(*v) || v->event != STREAMING_DATA_CHUNK || v->offset ||
        !v->bytes || v->bytes != v->record_bytes || v->data[v->bytes - 1] != 3) return;
    if ((kind == STREAMING_WAVEFORM && sequence == 9 && v->channels == 2 &&
         v->rate == 48000 && v->frame_bytes == 4 && v->bytes == 960 &&
         !strcmp(v->encoding, "pcm_s16le")) ||
        (kind == STREAMING_DEVICE_REPORT && v->bytes == 4096 && !v->channels &&
         !v->frame_bytes && !v->rate && !strcmp(v->encoding, "application/octet-stream")))
        ((State *)ctx)->effects |= 1u << kind;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingPadSourceExV2 ext = {
        .source = {
            .controller = {
                .base = {
                    .version = STREAMING_MEDIA_ABI, .id = "core.controller-source.test",
                    .contract = "controller-source/1",
                    .size = LEVEL == 3 ? sizeof(StreamingPadSourceExV2) :
                            LEVEL == 2 ? sizeof(StreamingPadSourceV2) : sizeof(StreamingControllerMediaV1),
                    .capabilities = STREAMING_CONTROLLER_BATTERY |
                                    (LEVEL == 1 ? 0 : STREAMING_ROLE_V2) |
                                    (LEVEL == 3 ? STREAMING_DATA_VIEW : 0),
                    .open = start, .close = free, .controllers = poll,
                },
                .battery = battery,
            },
            .details = details, .feedback = feedback, .surface = surface,
            .attached = attached, .battery_at = battery_at, .attributes = attributes,
        },
        .payload = payload,
    };
    return &ext.source.controller.base;
}
