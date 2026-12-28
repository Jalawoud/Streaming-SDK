/* In-memory C host and session. No network, launcher or device accesses. */
#include "stream_provider.h"
#include "stream_compat.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void mark(const char *event) {
    FILE *f = fopen(TEST_LOG, "a");
    if (!f) abort();
    fprintf(f, "%s-%s\n", ROLE, event);
    fclose(f);
}
static void *create(const StreamingOpenV1 *o) {
    if (!o || o->size < sizeof(*o) || o->window) return NULL;
    mark("open");
    return calloc(1, 1);
}
static void destroy(void *p) {
    mark("close");
    free(p);
}
static int equal(const uint8_t *b, size_t n, const char *s) {
    return n == strlen(s) && !memcmp(b, s, n);
}
static const uint8_t marker[] = {0, 0xff, 'a', '\n', 'b', 0};
#define BASE(T) {.version = STREAMING_MEDIA_ABI, .size = sizeof(T), \
    .id = "core." ROLE ".example", .contract = ROLE "/1", .open = create, .close = destroy}

#ifdef HOST
static int32_t call(void *ctx, const char *name, const uint8_t *args, size_t n,
                    StreamingWriteV1 write, void *destination) {
    (void)ctx;
    if (!strcmp(name, "discover") && equal(args, n, "[]")) {
        mark("discover");
        if (write(destination, (const uint8_t *)"fo", 2)) return -1;
        return write(destination, (const uint8_t *)"und", 3);
    }
    if (strcmp(name, "authorize")) return -1;
    mark("authorize");
    if (write(destination, marker, sizeof(marker)) != 0) return -1;
    if (equal(args, n, "{\"case\":\"deny\"}")) return -1;
    return write(destination, args, n);
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingHostProviderV1 table = {BASE(StreamingHostProviderV1), call};
    return &table.base;
}
#else
static int32_t negotiate(void *ctx, const uint8_t *request, size_t n,
                         const uint8_t *handoff, size_t bytes, StreamingWriteV1 write,
                         void *dest) {
    mark("negotiate");
    if (bytes != sizeof(marker) + n || memcmp(handoff, marker, sizeof(marker)) ||
        memcmp(handoff + sizeof(marker), request, n)) return -1;
    *(uint8_t *)ctx = equal(request, n, "{\"case\":\"fail_start\"}");
    const char *plan = "{\"contacts\":true,\"video\":{\"width\":1280,\"height\":720,"
                       "\"fps\":60,\"profile\":\"pyrowave10-hdr\"},\"private\":\"omitted\"}";
    if (equal(request, n, "{\"case\":\"invalid\"}")) plan = "{\"video\":false}";
    if (write(dest, (const uint8_t *)plan, strlen(plan))) return -1;
    return equal(request, n, "{\"case\":\"decline\"}") ? -1 : 0;
}
static int32_t start(void *ctx, const StreamingStreamIoV1 *io) {
    mark("start");
    if (io->version != 1 || io->size < sizeof(*io) || io->stopped(io->context))
        return -1;
    return *(uint8_t *)ctx ? -1 : 0;
}
static int32_t pump(void *ctx, const StreamingStreamIoV1 *io, uint64_t wait) {
    (void)ctx;
    mark("pump");
    if (wait == 0) return 0;
    if (wait == 1) return 1;
    if (wait != 2) return -1;
    void *out = io->context;
    const uint8_t unit[] = {1, 0, 3, 4};
    if (io->video(out, unit, 4, 23, 444, 1) != 1 ||
        io->video(out, NULL, 4, 23, 444, 1) != -1) return -1;
    VsPacket map[] = {{2, VS_RECORD_START}, {2, VS_LOST}};
    VsFrameV1 v = {.version = 1, .size = sizeof(v), .sequence = 42, .rtp = 123,
                   .flags = VS_INDEPENDENT | VS_HDR_ACTIVE, .critical = 1,
                   .source_us = 1001, .receive_us = io->now_us(),
                   .capture_host_us = 901, .data = unit, .bytes = 4,
                   .packets = map, .count = 2};
    v.reassembled_us = io->now_us();
    if (io->video_frame(out, &v) != 0) return -1;
    v.critical = 2;
    if (io->video_frame(out, &v) != -1) return -1;
    v.size = 8;
    if (io->video_frame(out, &v) != -1) return -1;

    StreamingDataViewV1 data = {.size = sizeof(data), .encoding = "pcm_s16le",
                         .frame_bytes = 4, .channels = 2, .rate = 48000,
                         .speaker_mask = 3, .event = STREAMING_DATA_BEGIN};
    if (io->submit(out, "audio-output", &data)) return -1;
    data.event = STREAMING_DATA_CHUNK;
    data.data = unit;
    data.record_bytes = data.bytes = sizeof(unit);
    if (io->submit(out, "audio-output", &data)) return -1;
    data.event = STREAMING_DATA_END;
    if (io->submit(out, "audio-output", &data) != -1) return -1;
    data.record_bytes = data.bytes = 0;
    if (io->submit(out, "audio-output", &data)) return -1;
    StreamingDataViewV1 split = {.size = sizeof(split), .encoding = "application/octet-stream",
                         .descriptor = (const uint8_t *)"{ }", .descriptor_bytes = 3,
                         .data = unit, .bytes = sizeof(unit), .record_bytes = 6,
                         .offset = 2};
    if (io->submit(out, "data-output", &split) != 1) return -1;
    split.offset = 3;
    if (io->submit(out, "data-output", &split) != -1) return -1;
    StreamingLocalFeedbackV1 pulse = {.low = 1, .high = 2, .duration_ms = 250};
    if (io->feedback(out, &pulse)) return -1;
    pulse.duration_ms++;
    if (io->feedback(out, &pulse) != -1) return -1;
    StreamingAudioClockV1 clock;
    if (io->audio_clock(out, &clock) != 1 || clock.position != 45 || !clock.time_us ||
        clock.rate != 48000 || clock.discontinuity != 9) return -1;
    io->discontinuity(out);
    return 2;
}
static int32_t event(void *ctx, const StreamingStreamIoV1 *io, const uint8_t *data, size_t n) {
    (void)ctx;
    (void)io;
    mark("event");
    return equal(data, n, "{\"kind\":\"refresh\"}") ? 0 : -1;
}
static void stop(void *ctx, const StreamingStreamIoV1 *io) {
    (void)ctx;
    mark("stop");
    io->discontinuity(io->context);
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingSessionProviderV1 table = {
        BASE(StreamingSessionProviderV1), negotiate, start, pump, event, stop
    };
    return &table.base;
}
#endif
