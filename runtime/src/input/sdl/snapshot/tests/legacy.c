/* Test-only V2 and ExV2 controller sources. Observe only two virtual pads.
 * Report validated callback kinds and count through the next input poll.
 * Opaque data is compared in memory and never issued as a device command. */
#include "provider_extensions.h"
#define SDL_MAIN_HANDLED
#include <SDL2/SDL.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    SDL_GameController *pads[2];
    uint32_t seen;
    int16_t count, period_us, peak, report_sum;
    uint8_t percent;
    int16_t approved_slots;
} Probe;

// Encode only the slots actually received, then consume the result at poll.
// -1 distinguishes a missing withdrawal notification from an empty update.
STREAMING_MEDIA_EXPORT void streaming_pad_telemetry_v1(
        void *ctx, const StreamingPadSnapshotV1 *samples, uint32_t count) {
    Probe *s = ctx;
    s->approved_slots = 0;
    for (uint32_t i = 0; i < count; ++i) {
        if (!samples || !samples[i].token || samples[i].slot >= 2 ||
            (s->approved_slots & (1 << samples[i].slot))) {
            s->approved_slots = -2;
            return;
        }
        s->approved_slots |= (int16_t)(1 << samples[i].slot);
    }
}

static void *start(const StreamingOpenV1 *info) {
    return info ? calloc(1, sizeof(Probe)) : NULL;
}
static void finish(void *p) {
    Probe *s = p;
    for (int i = 0; i < 2; ++i)
        if (s->pads[i]) SDL_GameControllerClose(s->pads[i]);
    free(s);
}

static int virtual_pair(void) {
    return SDL_NumJoysticks() == 2 &&
        SDL_JoystickIsVirtual(0) && SDL_JoystickIsVirtual(1);
}

static int32_t samples(void *p, StreamingControllerV1 *out, uint32_t capacity) {
    Probe *s = p;
    if (capacity < 2 || !virtual_pair()) return -1;
    SDL_GameControllerUpdate();
    for (int i = 0; i < 2; ++i) {
        if (!s->pads[i]) s->pads[i] = SDL_GameControllerOpen(i);
        if (!s->pads[i] || !SDL_GameControllerGetAttached(s->pads[i])) return -1;
        out[i] = (StreamingControllerV1){.family = 2};
    }
    /* Synthetic battery charge responds to a real virtual-axis change. */
    int axis = SDL_GameControllerGetAxis(s->pads[0], SDL_CONTROLLER_AXIS_TRIGGERLEFT);
    s->percent = axis > 16000 ? 29 : 63;
    out[0].state.buttons = s->seen;
    out[0].state.lx = s->count;
    out[0].state.ly = s->period_us;
    out[0].state.rx = s->peak;
    out[0].state.ry = s->report_sum;
    SDL_version v;
    SDL_GetVersion(&v);
    out[1].state.lx = v.minor;
    out[1].state.ly = v.patch;
    out[1].state.rx = s->approved_slots;
    s->approved_slots = -1;
    return 2;
}
static int32_t battery(void *p, uint8_t *state, uint8_t *percent) {
    *state = 2;
    *percent = ((Probe *)p)->percent;
    return 1;
}
static int32_t attached(void *p, uint8_t i) {
    return i == 1 && ((Probe *)p)->pads[1] != NULL;
}
static int32_t extra_battery(void *p, uint8_t i, uint8_t *state, uint8_t *percent) {
    if (!attached(p, i)) return 0;
    *state = 3;
    *percent = 87;
    return 1;
}

static void record(Probe *s, uint32_t kind, int valid) {
    ++s->count;
    s->seen |= valid && kind < 7 ? 1u << kind : 0x8000u;
}
static int measure(Probe *s, uint32_t kind, uint32_t sequence, const uint8_t *data, size_t n) {
    const int wave = kind == STREAMING_WAVEFORM;
    if ((!wave && kind != STREAMING_DEVICE_REPORT) ||
        sequence != (wave ? 13u : 14u) || !data ||
        n != (wave ? 960u : (TYPED ? 1061u : 63u))) return 0;
    for (size_t i = 0; i < n; ++i)
        if (data[i] != (uint8_t)(i * 73u + (wave ? 19u : 7u))) return 0;
    if (wave) {
        /* Peak of the left actuator in interleaved signed 16-bit LE. */
        int peak = 0;
        for (size_t i = 0; i < n; i += 4) {
            int sample = data[i] | (data[i + 1] << 8);
            if (sample >= 32768) sample -= 65536;
            if (abs(sample) > peak) peak = abs(sample);
        }
        s->peak = (int16_t)peak;
    } else {
        unsigned sum = 0;
        for (size_t i = 0; i < n; ++i) sum += data[i];
        s->report_sum = (int16_t)(sum & 32767u);
    }
    return 1;
}

static void feedback(void *p, const StreamingFeedbackV1 *e) {
    Probe *s = p;
    if (!virtual_pair() || !s->pads[0] || !s->pads[1]) {
        record(s, e->kind, 0);
        return;
    }
    int valid = !e->bytes && !e->sequence && !e->duration_ms;
    switch (e->kind) {
    case STREAMING_FEEDBACK_RESET:
        valid &= !e->low && !e->high;
        s->period_us = s->peak = s->report_sum = 0;
        SDL_GameControllerRumble(s->pads[0], 0, 0, 0);
        SDL_GameControllerRumbleTriggers(s->pads[1], 0, 0, 0);
        break;
    case STREAMING_MOTORS:
        if (e->low == 111 && e->high == 222) {
            /* Worker-only negative control. The trusted owner must reject
             * altered strengths even when the chosen pad is visible. */
            SDL_GameControllerRumble(s->pads[0], 112, 222, 30000);
        } else {
            valid &= e->low == 321 && e->high == 654;
            if (valid) SDL_GameControllerRumble(s->pads[0], e->low, e->high, 30000);
        }
        break;
    case STREAMING_TRIGGERS:
        valid &= e->low == 777 && e->high == 888;
        if (valid) SDL_GameControllerRumbleTriggers(s->pads[1], e->low, e->high, 30000);
        break;
    case STREAMING_MOTION_RATE:
        valid &= e->low == 2 && e->high == 125;
        if (valid) s->period_us = (int16_t)(1000000u / e->high);
        break;
    case STREAMING_WAVEFORM:
    case STREAMING_DEVICE_REPORT:
        valid = !TYPED && measure(s, e->kind, e->sequence, e->data, e->bytes);
        break;
    default:
        valid = 0;
    }
    record(s, e->kind, valid);
}

#if TYPED
static void payload(void *p, uint32_t kind, uint32_t sequence, const StreamingDataViewV1 *v) {
    const int wave = kind == STREAMING_WAVEFORM;
    int valid = v && v->size == sizeof(*v) && v->encoding &&
        !strcmp(v->encoding, wave ? "pcm_s16le" : "application/octet-stream") &&
        v->channels == (wave ? 2u : 0u) && v->rate == (wave ? 48000u : 0u) &&
        v->speaker_mask == 0 && v->frame_bytes == (wave ? 4u : 0u) &&
        v->bytes == v->record_bytes && !v->offset && !v->descriptor_bytes &&
        v->event == STREAMING_DATA_CHUNK && measure(p, kind, sequence, v->data, v->bytes);
    record(p, kind, valid);
}
#endif

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingPadSourceExV2 table = {
        .source = {
            .controller = {
                .base = {
                    .version = 1, .size = TYPED ? sizeof(table) : sizeof(table.source),
                    .id = "core.controller-source.probe", .contract = "controller-source/1",
                    .capabilities = STREAMING_CONTROLLER_BATTERY | STREAMING_ROLE_V2 |
                                    (TYPED ? STREAMING_DATA_VIEW : 0),
                    .open = start, .close = finish, .controllers = samples,
                },
                .battery = battery,
            },
            .feedback = feedback, .attached = attached, .battery_at = extra_battery,
        },
#if TYPED
        .payload = payload,
#endif
    };
    return &table.source.controller.base;
}
