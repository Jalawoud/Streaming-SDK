#define _POSIX_C_SOURCE 200809L
/* Runtime shutdown is a distinct capability. Two interpreter scopes can
 * guard the same registration and must arrange exactly one final release. */
#include "streaming_sdk.h"
#include <assert.h>
#include <pthread.h>
#include <stdatomic.h>
#include <string.h>

#define B(s) ((streaming_bytes){(const uint8_t *)(s), sizeof(s)-1})
static const streaming_bytes empty = {NULL, 0};
static atomic_int peers, releases, pins, calls;
static streaming_endpoint *parent;
static pthread_barrier_t start;

static void message(void *unused, streaming_bytes span) {
    (void)unused;
    assert(!span.len || span.data);
}
static int retire(streaming_endpoint *ep) {
    return streaming_call_v1(ep, B(STREAMING_METHOD_BRIDGE_RUNTIME_RETIRE), empty, message, NULL);
}
static streaming_endpoint *open_bridge(const streaming_peer *peer,
        const streaming_shared *const *services, size_t n, int expected) {
    streaming_endpoint *ep = NULL;
    int status = streaming_open_shared_v1(B(STREAMING_DOMAIN_BRIDGE), empty, peer,
                                          services, n, &ep, message, NULL);
    assert(status == expected && !!ep == !expected);
    return ep;
}
static streaming_shared *grant(streaming_endpoint *ep, streaming_bytes name) {
    streaming_shared *out = NULL;
    assert(!streaming_share_v1(ep, name, &out, message, NULL) && out);
    return out;
}
static void retain(void *ctx) {
    atomic_fetch_add((atomic_int *)ctx, 1);
}
static void release(void *ctx) {
    if (ctx == &peers) atomic_fetch_add(&releases, 1);
    assert(atomic_fetch_sub((atomic_int *)ctx, 1) == 1);
}
static int32_t invoke(void *ctx, streaming_bytes method, streaming_bytes data,
                      streaming_write writer, void *output) {
    assert(ctx == &peers && peers == 1 && method.len == 6);
    assert(retire(parent) == STREAMING_BUSY);
    atomic_fetch_add(&calls, 1);
    writer(output, data);
    return 0;
}
static void rendezvous(void) {
    int status = pthread_barrier_wait(&start);
    assert(!status || status == PTHREAD_BARRIER_SERIAL_THREAD);
}
static void *worker(void *context) {
    const streaming_shared *authority = context;
    streaming_endpoint *control = open_bridge(NULL, &authority, 1, 0);
    rendezvous();
    assert(!retire(control) && releases == 1);
    assert(!retire(control));
    assert(!streaming_close_v1(control));
    return NULL;
}
int main(void) {
    parent = open_bridge(NULL, NULL, 0, 0);
    streaming_endpoint *second = open_bridge(NULL, NULL, 0, 0);
    streaming_shared *own[] = {grant(parent, B(STREAMING_SHARE_BRIDGE_RUNTIME_CONTROL)),
                               grant(second, B(STREAMING_SHARE_BRIDGE_RUNTIME_CONTROL))};
    streaming_shared *token[] = {grant(parent, B(STREAMING_SHARE_BRIDGE_RUNTIME)),
                                 grant(second, B(STREAMING_SHARE_BRIDGE_RUNTIME))};
    const streaming_shared *both[] = {token[0], token[1]};
    const streaming_shared *same[] = {token[0], token[0]};
    streaming_peer peer = {1, sizeof(peer), &peers, invoke, retain, release};
    assert(!open_bridge(&peer, same, 2, STREAMING_INVALID) && !peers);
    streaming_endpoint *guarded = open_bridge(&peer, both, 2, 0);
    assert(peers == 1);
    /* The automatic registration guard never confers retirement authority. */
    assert(!retire(guarded));
    assert(!streaming_call_v1(guarded, B("invoke"), empty, message, NULL) && calls == 1);
    streaming_resource pin = {1, sizeof(pin), B("bytes"), "abc", 3, &pins, retain, release};
    assert(!streaming_bind_v1(guarded, B("pin"), &pin, message, NULL) && pins == 1);
    assert(retire(parent) == STREAMING_BUSY && retire(second) == STREAMING_BUSY);
    assert(!streaming_bind_v1(guarded, B("pin"), NULL, message, NULL) && !pins);
    assert(!streaming_close_v1(parent) && !streaming_close_v1(second));
    pthread_t a,b;
    assert(!pthread_barrier_init(&start, NULL, 3));
    assert(!pthread_create(&a, NULL, worker, own[0]));
    assert(!pthread_create(&b, NULL, worker, own[1]));
    rendezvous();
    assert(!pthread_join(a, NULL) && !pthread_join(b, NULL));
    assert(!pthread_barrier_destroy(&start));
    assert(!peers && releases == 1);
    assert(streaming_call_v1(guarded, B("invoke"), empty, message, NULL) == STREAMING_FAILED);
    assert(streaming_bind_v1(guarded, B("pin"), &pin, message, NULL) == STREAMING_FAILED);
    assert(!open_bridge(&peer, both, 2, STREAMING_FAILED));
    assert(!streaming_close_v1(guarded));
    for (size_t i=0; i<2; ++i) {
        streaming_release_shared_v1(own[i]);
        streaming_release_shared_v1(token[i]);
    }
    assert(!pins && !peers && releases == 1 && calls == 1);
}
