/* Packed CPU test images are valid only with the fixture selected by run.sh. */
#include "streaming_resources.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

static char reply[1024];
static int registration, context, replacement, src_pin, dst_pin, frame;
static int approved, delivered;
static _Alignas(4) unsigned char src[1024], dst[1024];

static streaming_bytes span(const char *s) {
    return (streaming_bytes){(const uint8_t *)s, strlen(s)};
}
static int matches(streaming_bytes b, const char *s) {
    return b.len == strlen(s) && !memcmp(b.data, s, b.len);
}
static void receive(void *unused, streaming_bytes b) {
    (void)unused;
    assert(b.len < sizeof reply);
    if (b.len) memcpy(reply, b.data, b.len);
    reply[b.len] = 0;
}
static void retain(void *p) { ++*(int *)p; }
static void release(void *p) { --*(int *)p; }

static void bind_slot(streaming_endpoint *ep, const char *name, const char *kind,
                      const void *data, size_t len, int *owner) {
    streaming_resource r = {STREAMING_ABI_V1, sizeof r, span(kind), data, len, owner, retain, release};
    assert(!streaming_bind_v1(ep, span(name), data ? &r : NULL, receive, NULL));
}
static int call(streaming_endpoint *ep, const char *method, const char *file) {
    unsigned char data[512];
    size_t n = 0;
    if (file) {
        FILE *input = fopen(file, "rb");
        assert(input);
        n = fread(data, 1, sizeof data, input);
        assert(n && feof(input));
        fclose(input);
    }
    reply[0] = 0;
    return streaming_call_v1(ep, span(method), (streaming_bytes){data, n}, receive, NULL);
}

static int32_t peer(void *owner, streaming_bytes method, streaming_bytes data,
                    streaming_write send, void *writer) {
    (void)data;
    assert(owner == &registration && registration == 1);
    streaming_view v;
    if (matches(method, "hdr.authorize")) {
        assert(!streaming_view_v1(span("context"), span("cuda.context"), &v));
        assert(v.address == &context && !v.len);
        assert(!streaming_view_v1(span("input"), span("cuda.rgba8"), &v));
        assert(v.address == src && v.len == sizeof src);
        send(writer, span(approved ? "true" : "false"));
        return STREAMING_OK;
    }
    assert(!streaming_view_v1(span("frame"), span("cuda.frame"), &v));
    assert(v.address == &frame);
    assert(!streaming_view_v1(span("stream"), span("cuda.stream"), &v));
    if (matches(method, "hdr.produce")) {
        assert(!streaming_view_v1(span("image"), span("cuda.rgba8"), &v));
        assert(v.address == src);
        src[0] = 0x34;
    } else {
        assert(matches(method, "hdr.release"));
        assert(!streaming_view_v1(span("image"), span("cuda.rgb10a2"), &v));
        assert(v.address == dst);
        putchar(dst[0]);
        ++delivered;
    }
    send(writer, span("true"));
    return STREAMING_OK;
}

int main(void) {
    streaming_peer p = {STREAMING_ABI_V1, sizeof p, &registration, peer, retain, release};
    streaming_endpoint *ep = NULL;
    assert(!streaming_open_v1(span("hdr"), span("{}"), &p, &ep, receive, NULL));
    bind_slot(ep, "gpu", "cuda.context", &context, 0, &context);
    bind_slot(ep, "sdr", "cuda.rgba8", src, sizeof src, &src_pin);
    bind_slot(ep, "pq", "cuda.rgb10a2", dst, sizeof dst, &dst_pin);
    bind_slot(ep, "work", "cuda.frame", &frame, 0, &frame);
    assert(call(ep, "open_with_packed_buffers", "packed-16.json") == STREAMING_FAILED);
    approved = 1;
    assert(!call(ep, "open_with_packed_buffers", "packed-16.json"));
    assert(strstr(reply, "\"packed\":true"));

    /* Authorization must still see the original pinned context. */
    bind_slot(ep, "gpu", "cuda.context", &replacement, 0, &replacement);
    bind_slot(ep, "sdr", "", NULL, 0, NULL);
    bind_slot(ep, "pq", "", NULL, 0, NULL);
    assert(context == 1 && src_pin == 1 && dst_pin == 1);
    assert(!call(ep, "enqueue_with_release", "frame.json"));
    assert(delivered == 1 && strstr(reply, "\"pending\":true"));
    streaming_view v;
    assert(streaming_view_v1(span("image"), span("cuda.rgba8"), &v) == STREAMING_UNSUPPORTED);
    bind_slot(ep, "work", "", NULL, 0, NULL);
    assert(frame == 1);
    assert(!call(ep, "is_idle", NULL) && !strcmp(reply, "true") && frame == 0);
    assert(!call(ep, "retire", NULL) && !strcmp(reply, "{\"Ok\":null}"));
    assert(!context && !src_pin && !dst_pin && replacement == 1);
    assert(!streaming_close_v1(ep));
    assert(!registration && !replacement);
}
