// Measure one accepted 5 ms output block and one focused mapper poll.
// The changing sequence identifies the exact submission that produced a report.
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#include <time.h>
#else
#include <windows.h>
#endif
#include "provider_extensions.h"
#include <stdlib.h>
#include <string.h>

typedef struct { uint32_t n; int pending; uint64_t rendered; } State;
static uint64_t render_time(void) {
#ifdef _WIN32
    LARGE_INTEGER ticks, hz;
    if (!QueryPerformanceCounter(&ticks) || !QueryPerformanceFrequency(&hz)) return 0;
    return (uint64_t)(ticks.QuadPart / hz.QuadPart) * 1000000 +
        (uint64_t)(ticks.QuadPart % hz.QuadPart) * 1000000 / (uint64_t)hz.QuadPart;
#else
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) return 0;
    return (uint64_t)t.tv_sec * 1000000 + (uint64_t)t.tv_nsec / 1000;
#endif
}
static void *start(const StreamingOpenV1 *info) {
    if (!info || info->window) return NULL;
    return calloc(1, sizeof(State));
}
static void reset(void *p) { *(State *)p = (State){0}; }
static int32_t pcm(void *p, const int16_t *data, uint32_t frames) {
    State *s = p;
    if (!data || frames != 240 || s->pending) return -1;
    if (!data[0]) return 1;
    // Simulate a fresh callback during submission and a future timestamp.
    s->rendered = data[0] == 23 ? render_time() : data[0] == 24 ? UINT64_MAX : 0;
    if (data[0] == 23 && !s->rendered) return -1;
    s->n++;
    s->pending = 1;
    return 0;
}
static int32_t submit(void *p, const StreamingDataViewV1 *v) {
    if (v->channels != 2 || v->rate != 48000 || v->bytes != 960 || !v->data) return -1;
    int16_t samples[480];
    memcpy(samples, v->data, sizeof(samples));
    return pcm(p, samples, 240);
}
static int32_t position(void *p, uint64_t now, StreamingAudioClockV1 *out) {
    State *s = p;
    if (s->pending != 1 || !now) return 0;
    s->pending = 2;
    *out = (StreamingAudioClockV1){240 * s->n, s->rendered ? s->rendered : now, 48000, 13};
    return 1;
}
static int32_t metrics(void *p, StreamingAudioMetricsV1 *out) {
    State *s = p;
    if (!s->n) return 0;
    *out = (StreamingAudioMetricsV1){s->n, 5000, 10000, 5000, 5000, 0, 0};
    return 1;
}
static int32_t map(void *p, const StreamingFocusedEventV1 *e, StreamingInputReportV1 *out, uint32_t n) {
    State *s = p;
    if (!n || !out || s->pending || e->base.kind != STREAMING_FOCUSED_POLL || !e->now_us) return -1;
    s->n++;
    s->pending = 2;
    if (s->n % 2 == 0) return STREAMING_DESKTOP_DEFAULT;
    *out = (StreamingInputReportV1){.base={STREAMING_SEND_RELATIVE, 0, (int32_t)s->n, -3}};
    return 1;
}
STREAMING_MEDIA_EXPORT int32_t streaming_poll_local_feedback_v1(
    void *p, uint64_t now, StreamingLocalFeedbackV1 *out) {
    State *s = p;
    if (s->pending != 2 || !now) return 0;
    s->pending = 0;
    if (!(s->n % 5)) return 0;
    *out = (StreamingLocalFeedbackV1){(uint16_t)s->n, 31, 7};
    return 1;
}
#define BASE(role, name, table) .version=1, .size=sizeof(table), .contract=role "/1", \
    .id="core." role "." name, .open=start, .close=free, .reset=reset
#define CAPS (STREAMING_ROLE_V2 | STREAMING_LOCAL_FEEDBACK_SOURCE | STREAMING_AUDIO_METRICS)
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingMapperV1 desktop = {
        {BASE("desktop-input","poll",StreamingMapperV1),
         .capabilities=STREAMING_EXTENDED_ROLE | STREAMING_LOCAL_FEEDBACK_SOURCE}, map};
    static const StreamingAudioOutputMetricsV2 device = {
#ifdef STREAMING_REPORT_PCM
        {{{BASE("audio-output","report",StreamingAudioOutputMetricsV2), .audio=pcm,
           .capabilities=CAPS},position}, NULL},metrics};
    (void)submit;
#else
        {{{BASE("audio-output","view",StreamingAudioOutputMetricsV2),
           .capabilities=CAPS | STREAMING_DATA_VIEW},position}, submit},metrics};
#endif
    if (!strcmp(contract, desktop.base.contract)) return &desktop.base;
    if (!strcmp(contract, device.output.output.base.contract)) return &device.output.output.base;
    return NULL;
}
