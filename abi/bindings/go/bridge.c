#include "bridge.h"
#include "_cgo_export.h"

/* Go handles remain integers in Go, including when a callback reaches a
 * foreign thread. No pointer into Go storage is retained in native code. */
static void retain(void *id) { goStreamingRetain((uintptr_t)id); }
static void release(void *id) { goStreamingRelease((uintptr_t)id); }
static void receive(void *id, streaming_bytes data) {
    goStreamingReceive((uintptr_t)id, data);
}
static int32_t invoke(void *id, streaming_bytes method, streaming_bytes input,
                      streaming_write write, void *writer) {
    return goStreamingInvoke((uintptr_t)id, method, input, write, writer);
}

int32_t go_sdk_open(const uint8_t *domain, size_t domain_len,
                    const uint8_t *config, size_t config_len, uintptr_t id,
                    streaming_endpoint **out, uintptr_t result) {
    streaming_peer peer = {STREAMING_ABI_V1, sizeof(streaming_peer),
                           (void *)id, invoke, retain, release};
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
