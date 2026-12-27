/* FFmpeg/libx264 conformance test. Write one H.264 access unit to stdout. */
#include "streaming.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

static streaming_bytes text(const char *s) {
    return (streaming_bytes){(const uint8_t *)s, strlen(s)};
}

typedef struct {
    uint8_t data[65536];
    size_t length;
} reply;

static void collect(void *ctx, streaming_bytes value) {
    reply *out = ctx;
    assert(value.len < sizeof out->data);
    if (value.len) memcpy(out->data, value.data, value.len);
    out->length = value.len;
    out->data[value.len] = 0;
}

static void call(streaming_endpoint *ep, const char *method, streaming_bytes input,
                 reply *out) {
    out->length = 0;
    int status = streaming_call_v1(ep, text(method), input, collect, out);
    if (status) fprintf(stderr, "%s failed (%d): %s\n", method, status, out->data);
    assert(!status && out->length);
}

int main(void) {
    reply out = {0};
    streaming_endpoint *ep = NULL;
    int status = streaming_open_v1(text("encoder"), text("{\"provider\":\"ffmpeg\"}"),
                                   NULL, &ep, collect, &out);
    assert(!status && ep);
    call(ep, "config",
         text("{\"codec\":\"H264\",\"width\":128,\"height\":96,"
              "\"frame_rate\":{\"numerator\":60,\"denominator\":1},"
              "\"bitrate_bps\":2000000,\"input\":{\"Cpu\":\"Rgba8\"}}"),
         &out);
    char route[4096];
    int n = snprintf(route, sizeof route, "{\"candidate\":\"software\",\"config\":%s}", out.data);
    assert(n > 0 && (size_t)n < sizeof route);
    call(ep, "probe", text(route), &out);
    assert(!strcmp((char *)out.data, "{\"Ok\":null}"));
    call(ep, "open", text(route), &out);
    assert(!strcmp((char *)out.data, "{\"Ok\":null}"));

    uint8_t picture[512 + 128 * 96 * 4] =
        "{\"Cpu\":{\"width\":128,\"height\":96,\"format\":\"Rgba8\",\"sequence\":7,"
        "\"timestamp_ns\":125,\"planes\":[{\"offset\":0,\"stride\":512}]}}\n";
    size_t header = strlen((char *)picture);
    for (size_t i = 0; i < 128 * 96 * 4; ++i) picture[header+i] = (uint8_t)i;
    call(ep, "submit", (streaming_bytes){picture, header + 128 * 96 * 4}, &out);
    assert(strstr((char *)out.data, "\"Ok\":true"));
    call(ep, "poll", text("null"), &out);
    uint8_t *newline = memchr(out.data, '\n', out.length);
    assert(newline);
    *newline = 0;
    assert(strstr((char *)out.data, "\"keyframe\":true"));
    assert(strstr((char *)out.data, "\"sequence\":7,"));
    assert(strstr((char *)out.data, "\"timestamp_ns\":125,"));
    size_t length = out.length - (size_t)(newline + 1 - out.data);
    assert(length > 0);
    size_t written = fwrite(newline + 1, 1, length, stdout);
    assert(written == length);
    call(ep, "cleanup", text("null"), &out);
    status = streaming_close_v1(ep);
    assert(!status);
    return 0;
}
