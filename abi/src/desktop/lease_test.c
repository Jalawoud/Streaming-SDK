/* Opaque sentinels exercise lifetime and view scope without GPU hardware. */
#include "streaming_resources.h"
#include "streaming_shared.h"
#include <assert.h>
#include <stdatomic.h>
#include <string.h>

static atomic_int texture, fence, peer, captures, maps, initialized, invoked;
static streaming_bytes text(const char *s) {
    return (streaming_bytes){(const uint8_t *)s, strlen(s)};
}
static int equals(streaming_bytes b, const char *s) {
    return b.len == strlen(s) && !memcmp(b.data, s, b.len);
}
static void retain(void *p) { atomic_fetch_add((atomic_int *)p, 1); }
static void release(void *p) { atomic_fetch_sub((atomic_int *)p, 1); }
static void writer(void *p, streaming_bytes bytes) {
    (void)p;
    (void)bytes;
}
static void bind_slot(streaming_endpoint *e, const char *name, const char *kind, atomic_int *owner) {
    streaming_resource r = {
        STREAMING_ABI_V1, sizeof r, text(kind), owner, 0, owner, retain, release
    };
    int status = streaming_bind_v1(e, text(name), owner ? &r : NULL, writer, NULL);
    assert(status == STREAMING_OK);
}
static void call(streaming_endpoint *e, const char *op, const char *data) {
    int status = streaming_call_v1(e, text(op), text(data), writer, NULL);
    assert(status == STREAMING_OK);
}
static void check(const char *name, const char *kind, const void *address) {
    streaming_view view = {0};
    int status = streaming_view_v1(text(name), text(kind), &view);
    assert((status == STREAMING_OK) == (address != NULL));
    assert(view.address == address && view.len == 0);
}
static int32_t invoke(void *ctx, streaming_bytes op, streaming_bytes data,
                      streaming_write write, void *out) {
    assert(ctx == &peer && peer == 1);
    if (equals(op, "desktop.service.invoke")) {
        assert(equals(data, "request"));
        ++invoked;
        write(out, data);
        return STREAMING_OK;
    }
    if (equals(op, "desktop.capture.init") || equals(op, "desktop.service.init")) {
        int status = streaming_service_v1(text("worker.cancelled"), text(""), writer, NULL);
        assert(status == STREAMING_OK);
        ++initialized;
        write(out, text(""));
        return STREAMING_OK;
    }
    assert(texture == 1 && fence == 1);
    if (equals(op, "desktop.capture")) {
        ++captures;
        check("texture", "d3d11.texture", NULL);
        write(out, text("{\"Native\":{\"width\":128,\"height\":96,\"sequence\":7,"
                        "\"timestamp_ns\":125,\"format\":{\"D3d11Texture\":\"Rgba8\"},"
                        "\"subresource_index\":0,\"resource\":\"surface\","
                        "\"synchronization\":{\"WindowsFence\":{\"resource\":\"sync\",\"value\":99}}}}\n"));
    } else if (equals(op, "desktop.capture.map")) {
        ++maps;
        check("texture", "d3d11.texture", &texture);
        check("fence", "d3d11.fence", &fence);
        write(out, text("\1"));
    } else if (equals(op, "desktop.accept") || equals(op, "desktop.inspect")) {
        check("texture", "d3d11.texture", &texture);
        check("fence", "d3d11.fence", &fence);
        check("texture", "d3d11.fence", NULL);
        write(out, (streaming_bytes){(const uint8_t *)(captures > 1 ? "\1" : "\0"), 1});
    } else {
        assert(equals(op, "desktop.capture.cleanup"));
        check("texture", "d3d11.texture", NULL);
        write(out, text(""));
    }
    return STREAMING_OK;
}
int main(void) {
    streaming_endpoint *e = NULL;
    streaming_peer p = {STREAMING_ABI_V1, sizeof p, &peer, invoke, retain, release};
    int status = streaming_open_v1(text("desktop"), text("{\"cleanup\":true}"), &p, &e, writer, NULL);
    assert(status == STREAMING_OK && peer == 1);
    bind_slot(e, "surface", "d3d11.texture", &texture);
    bind_slot(e, "sync", "d3d11.fence", &fence);
    call(e, "capture.start", "{\"init\":true,\"map\":true,\"resources\":{\"surface\":\"d3d11.texture\",\"sync\":\"d3d11.fence\"}}");
    bind_slot(e, "surface", "", NULL);
    bind_slot(e, "sync", "", NULL);
    call(e, "first.accept", "");
    assert(captures == 2 && maps == 2 && initialized == 1);
    call(e, "inspect", "");
    check("texture", "d3d11.texture", NULL);
    call(e, "capture.retire", "");
    call(e, "service.init", "");
    assert(initialized == 2);
    streaming_shared *slot = NULL, *worker = NULL;
    status = streaming_share_v1(e, text("desktop.slot"), &slot, writer, NULL);
    assert(status == STREAMING_OK);
    status = streaming_share_v1(e, text("desktop.service"), &worker, writer, NULL);
    assert(status == STREAMING_OK);
    status = streaming_close_v1(e);
    assert(status == STREAMING_OK && !texture && !fence && peer == 1);
    const streaming_shared *grants[] = {slot, worker};
    status = streaming_open_shared_v1(text("desktop"), text("{}"), NULL, grants, 2, &e, writer, NULL);
    assert(status == STREAMING_OK);
    streaming_release_shared_v1(slot);
    streaming_release_shared_v1(worker);
    call(e, "service.slot", "request");
    call(e, "service.invoke", "request");
    assert(invoked == 2);
    status = streaming_close_v1(e);
    assert(status == STREAMING_OK && !peer);
    return 0;
}
