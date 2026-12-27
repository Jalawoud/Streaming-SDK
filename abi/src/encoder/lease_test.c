/* ABI lifetime fixture. Opaque sentinel addresses exercise handle transport
 * only. The callback never passes them to a GPU driver or reads pixels. */
#include "streaming_resources.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>
#ifdef __APPLE__
#include <CoreFoundation/CoreFoundation.h>
#include <CoreVideo/CoreVideo.h>
#endif

typedef struct { int live; } owner;
static owner texture, fence, registration;
static int submissions;
static char output[2048];

static streaming_bytes text(const char *s) {
    return (streaming_bytes){(const uint8_t *)s, strlen(s)};
}
static int equals(streaming_bytes b, const char *s) {
    return b.len == strlen(s) && !memcmp(b.data, s, b.len);
}
static void retain(void *p) { ++((owner *)p)->live; }
static void release(void *p) { --((owner *)p)->live; }
static void write_output(void *p, streaming_bytes b) {
    (void)p;
    assert(b.len < sizeof output);
    if (b.len) memcpy(output, b.data, b.len);
    output[b.len] = 0;
}
static void bind_owner(streaming_endpoint *e, const char *name, const char *kind, owner *p) {
    streaming_resource r = {
        STREAMING_ABI_V1, sizeof r, text(kind), p, 0, p, retain, release
    };
    int status = streaming_bind_v1(e, text(name), p ? &r : NULL, write_output, NULL);
    assert(status == STREAMING_OK);
}
static int call(streaming_endpoint *e, const char *name, const char *data) {
    output[0] = 0;
    return streaming_call_v1(e, text(name), text(data), write_output, NULL);
}
static void view(const char *name, const char *kind, const owner *expected) {
    streaming_view v = {0};
    int status = streaming_view_v1(text(name), text(kind), &v);
    assert((status == STREAMING_OK) == (expected != NULL));
    assert(v.address == expected && v.len == 0);
}
static int32_t invoke(void *p, streaming_bytes method, streaming_bytes data,
                      streaming_write send, void *ctx) {
    assert(p == &registration && registration.live == 1);
    if (equals(method, "encoder.submit")) {
        view("texture", "d3d11.texture", &texture);
        view("texture", "d3d11.fence", NULL);
        view("fence", "d3d11.fence", submissions == 0 ? &fence : NULL);
        char packet[512];
        assert(data.len && data.len < sizeof packet && data.data[data.len-1] == '\n');
        memcpy(packet, data.data, data.len);
        packet[data.len] = 0;
        assert(strstr(packet, "\"resource\":\"texture\""));
        assert(!strstr(packet, "screen") && !strstr(packet, "ready"));
        if (submissions == 0) {
            assert(strstr(packet, "\"resource\":\"fence\""));
            assert(strstr(packet, "\"value\":99"));
        } else if (submissions == 1) {
            assert(strstr(packet, "\"acquire_key\":1,\"release_key\":2"));
        } else {
            assert(strstr(packet, "\"Ready\""));
        }
        ++submissions;
        send(ctx, text("{\"result\":{\"Ok\":false},\"decision\":{\"disposition\":\"Fulfilled\"}}"));
    } else {
        assert(equals(method, "encoder.open") || equals(method, "encoder.cleanup"));
        view("texture", "d3d11.texture", NULL);
        send(ctx, text("{\"Ok\":null}"));
    }
    return STREAMING_OK;
}

#ifdef __APPLE__
static void retain_image(void *p) { CFRetain(p); }
static void release_image(void *p) { CFRelease(p); }
static int32_t apple_invoke(void *p, streaming_bytes method, streaming_bytes data,
                            streaming_write send, void *ctx) {
    (void)p;
    (void)data;
    if (equals(method, "encoder.submit")) {
        streaming_view image = {0};
        int status = streaming_view_v1(text("texture"), text("cv.pixel_buffer"), &image);
        assert(status == STREAMING_OK && image.address && image.len == 0);
        CVPixelBufferRef pixels = (CVPixelBufferRef)image.address;
        assert(CVPixelBufferGetWidth(pixels) == 128 && CVPixelBufferGetHeight(pixels) == 96);
        assert(CVPixelBufferGetPixelFormatType(pixels) == kCVPixelFormatType_32BGRA);
        view("fence", "d3d11.fence", NULL);
        ++submissions;
        send(ctx, text("{\"result\":{\"Ok\":false},\"decision\":{\"disposition\":\"Fulfilled\"}}"));
    } else {
        assert(equals(method, "encoder.open") || equals(method, "encoder.cleanup"));
        send(ctx, text("{\"Ok\":null}"));
    }
    return STREAMING_OK;
}

static void apple_lease(void) {
    streaming_peer peer = {STREAMING_ABI_V1, sizeof peer, &registration, apple_invoke, retain, release};
    streaming_endpoint *ep = NULL;
    int status = streaming_open_v1(text("encoder"), text("{}"), &peer, &ep, write_output, NULL);
    assert(status == STREAMING_OK && ep);
    CVPixelBufferRef image = NULL;
    CVReturn created = CVPixelBufferCreate(NULL, 128, 96, kCVPixelFormatType_32BGRA, NULL, &image);
    assert(created == kCVReturnSuccess);
    streaming_resource r = {STREAMING_ABI_V1, sizeof r, text("cv.pixel_buffer"), image, 0,
                            image, retain_image, release_image};
    assert(!streaming_bind_v1(ep, text("screen"), &r, write_output, NULL));
    CFRelease(image);
    const char *packet = "{\"Native\":{\"width\":128,\"height\":96,\"format\":{\"CvPixelBuffer\":\"Bgra8\"},"
                         "\"sequence\":7,\"timestamp_ns\":125,\"subresource_index\":0,"
                         "\"resource\":\"screen\",\"synchronization\":\"Ready\"}}\n";
    assert(!call(ep, "retain_cv_pixel_buffer", packet) && !strcmp(output, "1"));
    bind_owner(ep, "screen", "", NULL);
    assert(!call(ep, "config", "{\"codec\":\"H264\",\"width\":128,\"height\":96,"
           "\"frame_rate\":{\"numerator\":60,\"denominator\":1},\"bitrate_bps\":2000000,"
           "\"input\":{\"Native\":{\"CvPixelBuffer\":\"Bgra8\"}}}"));
    char route[4096];
    int n = snprintf(route, sizeof route, "{\"candidate\":\"test\",\"config\":%s}", output);
    assert(n > 0 && (size_t)n < sizeof route);
    assert(!call(ep, "open", route) && !strcmp(output, "{\"Ok\":null}"));
    submissions = 0;
    assert(!call(ep, "submit_retained", "1"));
    assert(!call(ep, "submit_retained", "1"));
    assert(submissions == 2);
    assert(!call(ep, "release", "1"));
    assert(call(ep, "submit_retained", "1") != STREAMING_OK);
    assert(!streaming_close_v1(ep));
    assert(registration.live == 0);
}
#endif

#define HEADER "{\"Native\":{\"width\":128,\"height\":96,\"sequence\":7,\"timestamp_ns\":125," \
    "\"format\":{\"D3d11Texture\":\"Rgba8\"},\"subresource_index\":0," \
    "\"resource\":\"screen\",\"synchronization\":"
#define END "}}\n"
int main(void) {
    streaming_peer peer = {STREAMING_ABI_V1, sizeof peer, &registration, invoke, retain, release};
    streaming_endpoint *ep = NULL;
    int status = streaming_open_v1(text("encoder"), text("{}"), &peer, &ep, write_output, NULL);
    assert(status == STREAMING_OK && ep);
    assert(!call(ep, "config", "{\"codec\":\"H264\",\"width\":128,\"height\":96,"
           "\"frame_rate\":{\"numerator\":60,\"denominator\":1},\"bitrate_bps\":2000000,"
           "\"input\":{\"Native\":{\"D3d11Texture\":\"Rgba8\"}}}"));
    char route[4096];
    int n = snprintf(route, sizeof route, "{\"candidate\":\"test\",\"config\":%s}", output);
    assert(n > 0 && (size_t)n < sizeof route);
    assert(!call(ep, "open", route) && !strcmp(output, "{\"Ok\":null}"));
    const char *packet = HEADER "{\"WindowsFence\":{\"resource\":\"ready\",\"value\":99}}" END;
    assert(call(ep, "submit", packet) != STREAMING_OK);
    bind_owner(ep, "screen", "d3d11.texture", &texture);
    bind_owner(ep, "ready", "d3d11.texture", &fence);
    assert(call(ep, "submit", packet) != STREAMING_OK);
    bind_owner(ep, "ready", "d3d11.fence", &fence);
    assert(call(ep, "submit", HEADER "{\"WindowsFence\":{\"resource\":123,\"value\":99}}" END) != STREAMING_OK);
    assert(call(ep, "submit", HEADER "\"Ready\"" END "pixels") != STREAMING_OK);
    assert(!call(ep, "submit", packet));
    view("texture", "d3d11.texture", NULL);
    view("fence", "d3d11.fence", NULL);
    assert(!call(ep, "submit", HEADER "{\"WindowsKeyedMutex\":{\"acquire_key\":1,\"release_key\":2}}" END));
    assert(!call(ep, "submit", HEADER "\"Ready\"" END));
    assert(submissions == 3);
    assert(call(ep, "retain_cv_pixel_buffer", packet) != STREAMING_OK);
    assert(!call(ep, "retain", packet) && !strcmp(output, "1"));
    bind_owner(ep, "screen", "", NULL);
    bind_owner(ep, "ready", "", NULL);
    assert(texture.live == 1 && fence.live == 1);
    assert(call(ep, "submit_retained", "1") != STREAMING_OK);
    assert(!call(ep, "release", "1"));
    assert(texture.live == 0 && fence.live == 0);
    assert(call(ep, "release", "1") != STREAMING_OK);
    assert(!streaming_close_v1(ep));
    assert(registration.live == 0);
#ifdef __APPLE__
    apple_lease();
#endif
    return 0;
}
