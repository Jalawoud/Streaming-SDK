// Exercises only distributable SDK contracts. No filesystem, sockets or
// environment variables are needed in either the native or isolated library.
#if defined(STREAMING_CONTROL_FIXTURE) && !defined(_WIN32)
#define _POSIX_C_SOURCE 200809L
#include <time.h>
#elif defined(STREAMING_CONTROL_FIXTURE)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#endif
#include "stream_provider.h"
#include "stream_compat.h"
#include <stdlib.h>
#include <string.h>

typedef struct { unsigned step; uint64_t end; } State;
static void *open_provider(const StreamingOpenV1 *info) {
    if (!info || info->window || info->size < sizeof(*info)) return NULL;
    return calloc(1, sizeof(State));
}
static void reset(void *p) { ((State *)p)->step = 0; }

static const uint8_t ticket[] = {0, 'a', 0, 0xff, 21, 0, 91};
static const uint8_t block[] = {5, 0, 8, 0, 13, 0, 21, 255};
static const uint8_t descriptor[] = "{\"media\":\"exchange\"}";
static int32_t command(void *p, const char *name, const uint8_t *args, size_t length,
                       StreamingWriteV1 write, void *dest) {
    (void)p;
    if (!strcmp(name, "discover")) {
        if (length != 2 || memcmp(args, "[]", 2)) return -2;
        static const uint8_t answer[] = "{\"hosts\":[{\"name\":\"Room\",\"address\":\"demo:7\"}]}";
        if (write(dest, answer, 7)) return -3;
        return write(dest, answer + 7, sizeof(answer) - 8);
    }
    if (strcmp(name, "authorize") || !length || args[0] != '{') return -4;
    return write(dest, ticket, sizeof(ticket));
}

static int32_t negotiate(void *p, const uint8_t *request, size_t n,
                         const uint8_t *handoff, size_t length,
                         StreamingWriteV1 write, void *dest) {
    if (!n || request[0] != '{' || length != sizeof(ticket) || memcmp(handoff, ticket, length))
        return -5;
    ((State *)p)->step = 1;
    static const uint8_t answer[] = "{\"video\":null}";
    return write(dest, answer, sizeof(answer) - 1);
}

static int32_t data(void *p, const StreamingDataViewV1 *v) {
    State *s = p;
    if (v->size != sizeof(*v) || strcmp(v->encoding, "demo/sensor") ||
        v->descriptor_bytes != sizeof(descriptor) - 1 ||
        memcmp(v->descriptor, descriptor, sizeof(descriptor) - 1)) return -1;
    if (s->step == 0 && v->event == STREAMING_DATA_BEGIN && !v->bytes) { ++s->step; return 0; }
    if (s->step == 1 && v->event == STREAMING_DATA_CHUNK &&
        v->record_bytes == (UINT64_C(1) << 36) && v->offset == v->record_bytes - sizeof(block) &&
        v->bytes == sizeof(block) && !memcmp(v->data, block, sizeof(block))) {
        ++s->step;
        return 1; // propagate explicit backpressure
    }
    if (s->step == 2 && v->event == STREAMING_DATA_END && !v->bytes) { ++s->step; return 0; }
    return -1;
}

static int32_t audio(void *p, const StreamingDataViewV1 *v) {
    if (strcmp(v->encoding, "demo/audio") || v->channels != 300 || v->rate != 192000 ||
        v->frame_bytes != 1200 || v->record_bytes != 3600 || v->offset != 1200 ||
        v->bytes != sizeof(block) || memcmp(v->data, block, sizeof(block))) return -1;
    ((State *)p)->step = 9;
    return 0;
}
static int32_t clock_sample(void *p, uint64_t now, StreamingAudioClockV1 *sample) {
    if (((State *)p)->step != 9 || !now) return 0;
    *sample = (StreamingAudioClockV1){2718, now, 192000, 23};
    return 1;
}
static int32_t metrics(void *p, StreamingAudioMetricsV1 *v) {
    if (((State *)p)->step != 9) return 0;
    *v = (StreamingAudioMetricsV1){7, 300, 501, 201, 135, 3, 5};
    return 1;
}
STREAMING_MEDIA_EXPORT int32_t streaming_poll_local_feedback_v1(
    void *p, uint64_t now, StreamingLocalFeedbackV1 *v) {
    if (((State *)p)->step != 9 || !now) return 0;
    *v = (StreamingLocalFeedbackV1){39, 543, 14};
    return 1;
}

static int32_t start(void *p, const StreamingStreamIoV1 *io) {
    State *s = p;
    if (s->step != 1 || io->size < sizeof(*io) || io->version != 1 || io->stopped(io->context))
        return -9;
    ++s->step;
    return 0;
}
#ifdef STREAMING_INGRESS_FIXTURE
static int32_t ingress(const StreamingStreamIoV1 *io) {
    if (io->version != 1 || io->size < sizeof(*io) || !io->video_frame) return -17;
    void *ctx = io->context;
    // Prove that a discontinuity drops the old frame, requests a new
    // independent picture, then accepts both legacy and packet forms.
    if (io->video(ctx, block, sizeof(block), 1, 10, 1)) return -18;
    io->discontinuity(ctx);
    if (io->video(ctx, block, sizeof(block), 2, 20, 0) != 1 ||
        io->video(ctx, block, sizeof(block), 3, 3000, 1)) return -19;
    const VsPacket packets[] = {{5,VS_RECORD_START},{3,VS_LOST}};
    VsFrameV1 frame = {.version=1, .size=sizeof(frame), .flags=VS_INDEPENDENT,
        .critical=2, .data=block, .bytes=sizeof(block), .packets=packets, .count=2,
        .sequence=4, .rtp=61000, .source_us=4123, .capture_host_us=77};
    if (io->video_frame(ctx, &frame) != -1) return -20; // a critical packet is missing
    frame.critical = 1;
    if (io->video_frame(ctx, &frame)) return -21;
    StreamingLocalFeedbackV1 pulse = {500, 81, 20};
    if (io->feedback(ctx, &pulse)) return -22;
    pulse.duration_ms = 251;
    return io->feedback(ctx, &pulse) == -1 ? 1 : -23;
}
#endif
static int32_t pump(void *p, const StreamingStreamIoV1 *io, uint64_t wait) {
#ifdef STREAMING_INGRESS_FIXTURE
    if (wait == 1500) return ingress(io);
#endif
    State *s = p;
    if (!wait || io->stopped(io->context) || s->step < 2) return -10;
    if (s->step == 3) {
#ifdef STREAMING_CONTROL_FIXTURE
        // Keep the disposable data-only session alive for asynchronous
        // hook polls without contacting a real server.
        const uint64_t now = io->now_us();
        if (!s->end) s->end = now + 750000;
        if (now < s->end) {
#ifdef _WIN32
            Sleep(5);
#else
            const struct timespec delay = {0, 5000000};
            nanosleep(&delay, NULL);
#endif
            return 0;
        }
#endif
        return 1;
    }
    if (!io->now_us()) return 0;
    void *ctx = io->context;
    StreamingDataViewV1 view = {.size=sizeof(view), .encoding="demo/sensor",
        .event=STREAMING_DATA_BEGIN, .descriptor=descriptor, .descriptor_bytes=sizeof(descriptor)-1};
    if (io->submit(ctx, "unrelated", &view) != -1 || io->submit(ctx, "data-output", &view) != 0)
        return -11;
    view.event = STREAMING_DATA_CHUNK;
    view.record_bytes = UINT64_C(1) << 36;
    view.offset = view.record_bytes - sizeof(block);
    view.bytes = sizeof(block);
    view.data = block;
    if (io->submit(ctx, "data-output", &view) != 1) return -12;
    view.record_bytes = view.offset = view.bytes = 0;
    view.event = STREAMING_DATA_END;
    if (io->submit(ctx, "data-output", &view) != 0) return -13;
    view = (StreamingDataViewV1){.size=sizeof(view), .encoding="demo/audio", .channels=300,
        .rate=192000, .frame_bytes=1200, .record_bytes=3600, .offset=1200, .bytes=sizeof(block),
        .data=block};
    if (io->submit(ctx, "audio-output", &view)) return -14;
    StreamingAudioClockV1 sample;
    if (io->audio_clock(ctx, &sample) != 1 || sample.rate != 192000 || sample.position != 2718 ||
        sample.discontinuity != 23 || !sample.time_us || sample.time_us > io->now_us()) return -15;
    // A headless session has neither a controller nor a video pipeline.
    StreamingLocalFeedbackV1 pulse = {500, 81, 2};
    VsFrameV1 v = {.version=1, .size=sizeof(v), .flags=VS_INDEPENDENT, .data=block, .bytes=sizeof(block)};
    if (io->feedback(ctx, &pulse) != -1 ||
        io->video(ctx, block, sizeof(block), 1, 2, 1) != -1 || io->video_frame(ctx, &v) != -1)
        return -16;
    io->discontinuity(ctx);
    ++s->step;
    return 2;
}
static int32_t event(void *p, const StreamingStreamIoV1 *io, const uint8_t *json, size_t n) {
    (void)p;
    return !io->now_us() || !n || json[0] != '{' ? -1 : 0;
}
static void stop(void *p, const StreamingStreamIoV1 *io) {
    if (io->now_us()) ++((State *)p)->step;
}
#define BASE(slot,type) .version=STREAMING_MEDIA_ABI, .size=sizeof(type), \
    .contract=slot "/1", .id="core." slot ".exchange", .open=open_provider, .close=free, .reset=reset
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingHostProviderV1 host = {{BASE("host-provider",StreamingHostProviderV1)}, command};
    static const StreamingSessionProviderV1 session = {
        {BASE("session-provider",StreamingSessionProviderV1)}, negotiate, start, pump, event, stop};
    static const StreamingDataOutputV1 sink = {
        {BASE("data-output",StreamingDataOutputV1), .capabilities=STREAMING_DATA_VIEW}, data};
    static const StreamingAudioOutputMetricsV2 device = {
        {{{BASE("audio-output",StreamingAudioOutputMetricsV2),
            .capabilities=STREAMING_DATA_VIEW | STREAMING_ROLE_V2 | STREAMING_AUDIO_METRICS |
                          STREAMING_LOCAL_FEEDBACK_SOURCE}, clock_sample}, audio}, metrics};
    if (!strcmp(contract, host.base.contract)) return &host.base;
    if (!strcmp(contract, session.base.contract)) return &session.base;
    if (!strcmp(contract, sink.base.contract)) return &sink.base;
    if (!strcmp(contract, device.output.output.base.contract)) return &device.output.output.base;
    return NULL;
}
