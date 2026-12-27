/* Exercise lifetime and dynamic scope at the public C boundary, including
 * nested dispatch and callbacks on an unrelated thread. */
#include "streaming_sdk.h"
#include "streaming_catalog.h"
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <string.h>

#define B(str) ((streaming_bytes){(const uint8_t *)(str), sizeof(str) - 1})
static const streaming_bytes empty = {NULL, 0};
static streaming_endpoint *source;
static int peer_pins, pins, releases;
static int same(streaming_bytes a, streaming_bytes b) {
    return a.len == b.len && (a.len == 0 || !memcmp(a.data, b.data, a.len));
}
static void fail(void *unused, streaming_bytes reply) {
    (void)unused;
    (void)reply;
    assert(0 && "unexpected diagnostic");
}
static void diagnostic(void *unused, streaming_bytes reply) {
    (void)unused;
    assert(reply.data && reply.len);
}
static void no_access(void) {
    streaming_view view = {(void *)&pins, 1};
    assert(streaming_view_v1(B("payload"), B("bytes"), &view) == STREAMING_UNSUPPORTED);
    assert(!view.address && !view.len);
    assert(streaming_service_v1(B("echo"), empty, diagnostic, NULL) == STREAMING_UNSUPPORTED);
}
static int32_t downstream(void *context) {
    (void)context;
    no_access();
    return STREAMING_PRESENT_ACCEPTED;
}
static int32_t hook(void *context, streaming_present_next next, void *token) {
    (void)context;
    no_access();
    return next(token);
}
struct result {
    streaming_bytes expected;
    int writes;
};
static void compare(void *ctx, streaming_bytes reply) {
    struct result *r = ctx;
    assert(!r->writes++ && same(reply, r->expected));
    /* An SDK reply writer is not the peer that received the grant. */
    no_access();
}
static void call(streaming_endpoint *ep, streaming_bytes name,
                 streaming_bytes input, streaming_bytes expected) {
    struct result r = {expected, 0};
    assert(!streaming_call_v1(ep, name, input, compare, &r));
    assert(r.writes == 1);
}
static void retain(void *ctx) { ++*(int *)ctx; }
static void release(void *ctx) {
    int *count = ctx;
    assert(*count > 0);
    --*count;
    if (ctx == &pins) {
        ++releases;
        assert(streaming_close_v1(source) == STREAMING_BUSY);
    }
}
static void *worker(void *ctx) {
    no_access();
    if (ctx) {
        const streaming_shared *store = ctx;
        streaming_endpoint *child = NULL;
        assert(!streaming_open_shared_v1(B("bridge"), empty, NULL, &store, 1, &child, fail, NULL));
        call(child, B("get"), empty, B("first"));
        call(child, B("set"), B("second"), empty);
        assert(streaming_call_v1(child, B("resource"), B("blob"), diagnostic, NULL) == STREAMING_INVALID);
        assert(!streaming_close_v1(child));
    }
    return NULL;
}
static void run_worker(void *ctx) {
    pthread_t other;
    assert(!pthread_create(&other, NULL, worker, ctx));
    assert(!pthread_join(other, NULL));
}
static int32_t invoke(void *ctx, streaming_bytes name, streaming_bytes input,
                      streaming_write write, void *writer) {
    assert(ctx == &peer_pins && peer_pins == 1);
    if (same(name, B("invoke"))) {
        no_access();
    } else {
        assert(same(name, B("scoped")));
        assert(streaming_bind_v1(source, B("blob"), NULL, fail, NULL) == STREAMING_BUSY);
        streaming_shared *s = NULL;
        assert(streaming_share_v1(source, B("store"), &s, fail, NULL) == STREAMING_BUSY && !s);
        streaming_view view;
        assert(streaming_view_v1(B("payload"), B("wrong"), &view) == STREAMING_UNSUPPORTED);
        assert(!view.address && !view.len);
        assert(!streaming_view_v1(B("payload"), B("bytes"), &view));
        assert(view.address == input.data && view.len == input.len);
        run_worker(NULL);
        assert(streaming_present_v1(hook, NULL, downstream, NULL) == STREAMING_PRESENT_ACCEPTED);
        /* A nested endpoint neither sees nor removes the outer grants. */
        streaming_endpoint *child = NULL;
        assert(!streaming_open_v1(B("bridge"), empty, NULL, &child, fail, NULL));
        call(child, B("echo"), input, input);
        assert(!streaming_close_v1(child));
        assert(!streaming_view_v1(B("payload"), B("bytes"), &view));
        assert(streaming_service_v1(B("invalid"), input, diagnostic, NULL) == STREAMING_UNSUPPORTED);
        struct result result = {input, 0};
        assert(!streaming_service_v1(B("echo"), input, compare, &result));
        assert(result.writes == 1);
    }
    write(writer, input);
    return 0;
}
int main(void) {
    no_access();
    streaming_peer peer = {1, sizeof(peer), &peer_pins, invoke, retain, release};
    assert(!streaming_open_v1(B(STREAMING_DOMAIN_BRIDGE), empty, &peer, &source, fail, NULL));
    streaming_resource bytes = {1, sizeof(bytes), B("bytes"), "123", 3, &pins, retain, release};
    assert(!streaming_bind_v1(source, B("blob"), &bytes, fail, NULL) && pins == 1);
    bytes.size = 8;
    assert(streaming_bind_v1(source, B("blob"), &bytes, diagnostic, NULL) == STREAMING_INVALID);
    bytes.size = sizeof(bytes);
    bytes.len = (size_t)-1;
    assert(streaming_bind_v1(source, B("blob"), &bytes, diagnostic, NULL) == STREAMING_INVALID);
    bytes.len = 1;
    assert(streaming_bind_v1(source, B("a\0b"), &bytes, diagnostic, NULL) == STREAMING_INVALID);
    bytes.retain = NULL;
    assert(streaming_bind_v1(source, B("blob"), &bytes, diagnostic, NULL) == STREAMING_INVALID);
    bytes.retain = retain;
    call(source, B("resource"), B("blob"), B("3"));
    assert(pins == 1 && !releases);
    assert(!streaming_bind_v1(source, B("blob"), &bytes, fail, NULL));
    assert(pins == 1 && releases == 1);
    call(source, B("resource"), B("blob"), B("1"));
    call(source, B("scoped"), B("a\0b"), B("a\0b"));
    call(source, B("invoke"), empty, empty);
    no_access();
    streaming_shared *store = NULL;
    assert(!streaming_share_v1(source, B(STREAMING_SHARE_BRIDGE_STORE), &store, fail, NULL));
    call(source, B("set"), B("first"), empty);
    run_worker(store);
    call(source, B("get"), empty, B("second"));
    assert(!streaming_close_v1(source));
    assert(!peer_pins && !pins && releases == 2);
    const streaming_shared *args[] = {store,store};
    streaming_endpoint *child = NULL;
    assert(streaming_open_shared_v1(B("bridge"), empty, NULL, args, 2, &child, diagnostic, NULL) == STREAMING_INVALID && !child);
    assert(streaming_open_shared_v1(B("bridge"), empty, NULL, NULL, 1, &child, diagnostic, NULL) == STREAMING_INVALID && !child);
    assert(!streaming_open_shared_v1(B("bridge"), empty, NULL, args, 1, &child, fail, NULL));
    streaming_release_shared_v1(store);
    call(child, B("get"), empty, B("second"));
    assert(!streaming_close_v1(child));
    streaming_release_shared_v1(NULL);
}
