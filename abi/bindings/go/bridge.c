#include "bridge.h"
#include <string.h>
#include "_cgo_export.h"

/* A unique identity while the calling thread stays alive. Go compares the
 * integer only while the owner is pinned and never dereferences it. */
uintptr_t go_sdk_thread(void) {
    static _Thread_local char marker;
    return (uintptr_t)&marker;
}

/* Go handles remain integers in Go, including when a callback reaches a
 * foreign thread. Only explicitly pinned native resource addresses may
 * reference Go storage after the call returns. */
static void retain(void *id) { goStreamingRetain((uintptr_t)id); }
static void release(void *id) { goStreamingRelease((uintptr_t)id); }
static void receive(void *id, streaming_bytes data) {
    /* Empty Rust spans can carry a dangling non-NULL sentinel. Never pass
     * that address to the Go stack scanner. */
    if (!data.len) data.data = NULL;
    goStreamingReceive((uintptr_t)id, data);
}
static int32_t invoke(void *id, streaming_bytes method, streaming_bytes input,
                      streaming_write write, void *writer) {
    if (!method.len) method.data = NULL;
    if (!input.len) input.data = NULL;
    return goStreamingInvoke((uintptr_t)id, method, input, write, writer);
}

int32_t go_sdk_open(const uint8_t *domain, size_t domain_len,
                    const uint8_t *config, size_t config_len, uintptr_t id,
                    streaming_shared **services, size_t count,
                    streaming_endpoint **out, uintptr_t result) {
    streaming_peer peer = {STREAMING_ABI_V1, sizeof(streaming_peer),
                           (void *)id, invoke, retain, release};
    if (count) {
        return streaming_open_shared_v1((streaming_bytes){domain, domain_len},
            (streaming_bytes){config, config_len}, id ? &peer : NULL,
            (const streaming_shared *const *)services, count, out, receive, (void *)result);
    }
    return streaming_open_v1((streaming_bytes){domain, domain_len},
                             (streaming_bytes){config, config_len},
                             id ? &peer : NULL, out, receive, (void *)result);
}

int32_t go_sdk_call(streaming_endpoint *endpoint, const uint8_t *method,
                    size_t method_len, const uint8_t *input, size_t input_len,
                    uintptr_t result) {
    return streaming_call_v1(endpoint, (streaming_bytes){method, method_len},
                             (streaming_bytes){input, input_len}, receive,
                             (void *)result);
}

void go_sdk_reply(streaming_write write, void *writer, const uint8_t *data,
                  size_t len) {
    write(writer, (streaming_bytes){data, len});
}

int32_t go_sdk_bind(streaming_endpoint *endpoint, const uint8_t *name, size_t n,
                    const uint8_t *kind, size_t k, const void *address, size_t len,
                    uintptr_t token, uintptr_t id, uintptr_t result) {
    if (token) address = (const void *)token;
    streaming_resource resource = {STREAMING_ABI_V1, sizeof(streaming_resource),
        {kind, k}, address, len, (void *)id, retain, release};
    return streaming_bind_v1(endpoint, (streaming_bytes){name, n},
                             id ? &resource : NULL, receive, (void *)result);
}

int32_t go_sdk_view(const uint8_t *name, size_t n, const uint8_t *kind, size_t k,
                    streaming_view *out, uintptr_t *token) {
    streaming_view view = {0};
    int32_t status = streaming_view_v1((streaming_bytes){name, n}, (streaming_bytes){kind, k}, &view);
    /* Only byte views permit an empty sentinel. Opaque handles can have
     * zero length with a meaningful address. */
    if (!view.len && k == 5 && !memcmp(kind, "bytes", 5)) view.address = NULL;
    if (token) {
        *token = (uintptr_t)view.address;
        view.address = NULL;
    }
    *out = view;
    return status;
}

int32_t go_sdk_service(const uint8_t *method, size_t m, const uint8_t *input,
                       size_t n, uintptr_t result) {
    return streaming_service_v1((streaming_bytes){method, m}, (streaming_bytes){input, n},
                                receive, (void *)result);
}

int32_t go_sdk_share(streaming_endpoint *endpoint, const uint8_t *name, size_t n,
                     streaming_shared **out, uintptr_t result) {
    return streaming_share_v1(endpoint, (streaming_bytes){name, n}, out, receive, (void *)result);
}

/* Continuation pointers never escape their thread or callback. A Go closure
 * only captures a unique handle number. Nested calls restore the outer scope. */
struct presentation {
    uintptr_t id;
    streaming_present_next next;
    void *token;
    struct presentation *previous;
};

static _Thread_local struct presentation *active;

static int32_t submit(void *context) {
    return goStreamingSubmit((uintptr_t)context);
}

static int32_t hook(void *context, streaming_present_next next, void *token) {
    struct presentation local = {(uintptr_t)context, next, token, active};
    active = &local;
    int32_t result = goStreamingHook(local.id);
    active = local.previous;
    return result;
}

int32_t go_sdk_next(uintptr_t id) {
    for (struct presentation *p = active; p; p = p->previous) {
        if (p->id == id) return p->next(p->token);
    }
    return STREAMING_PRESENT_INVALID;
}

int32_t go_sdk_present(uintptr_t id) {
    return streaming_present_v1(hook, (void *)id, submit, (void *)id);
}
