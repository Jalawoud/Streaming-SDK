#include "streaming_resources.h"
#include <assert.h>
#include <string.h>

#define BYTES(x) ((streaming_bytes){(const uint8_t *)(x), sizeof(x) - 1})
#define RESULT "{\"result\":\"data\",\"decision\":{\"disposition\":\"Fulfilled\"}}\n"

typedef struct fixture {
    unsigned live, calls;
} fixture;

static void retain(void *ctx) { ++((fixture *)ctx)->live; }
static void release(void *ctx) { --((fixture *)ctx)->live; }
static void expect(void *ctx, streaming_bytes value) {
    const streaming_bytes *wanted = ctx;
    assert(wanted && value.len == wanted->len);
    assert(!memcmp(value.data, wanted->data, value.len));
}
static void ignore(void *ctx, streaming_bytes value) {
    (void)ctx;
    (void)value;
}
static int equal(streaming_bytes key, const char *name) {
    return key.len == strlen(name) && !memcmp(key.data, name, key.len);
}
static int32_t invoke(void *ctx, streaming_bytes key, streaming_bytes input,
                      streaming_write write, void *writer) {
    fixture *state = ctx;
    assert(state->live == 1);
    streaming_bytes next = BYTES("hooks.next");
    if (equal(key, "hooks.enter.edit")) {
        streaming_bytes original = BYTES("a\0b");
        expect(&original, input);
        streaming_bytes result = BYTES("\0b\0a");
        assert(streaming_service_v1(next, BYTES("b\0a"), expect, &result) == STREAMING_OK);
        assert(streaming_service_v1(next, input, ignore, NULL) == STREAMING_INVALID);
        write(writer, BYTES(""));
    } else {
        assert(equal(key, "hooks.provider"));
        streaming_bytes modified = BYTES("b\0a");
        expect(&modified, input);
        assert(streaming_service_v1(next, input, ignore, NULL) == STREAMING_UNSUPPORTED);
        ++state->calls;
        write(writer, BYTES(RESULT "b\0a"));
    }
    return STREAMING_OK;
}

int main(void) {
    fixture state = {0};
    streaming_peer peer = {STREAMING_ABI_V1, sizeof(peer), &state, invoke, retain, release};
    streaming_endpoint *ep = NULL;
    streaming_bytes config = BYTES("{\"thread_local\":true,\"handlers\":[{\"kind\":\"push\",\"name\":\"edit\"}]}");
    assert(streaming_open_v1(BYTES("hooks"), config, &peer, &ep, ignore, NULL) == STREAMING_OK);
    streaming_bytes reply = BYTES(RESULT "b\0a");
    assert(streaming_call_v1(ep, BYTES("run"), BYTES("a\0b"), expect, &reply) == STREAMING_OK);
    assert(streaming_service_v1(BYTES("hooks.next"), BYTES(""), ignore, NULL) == STREAMING_UNSUPPORTED);
    assert(streaming_close_v1(ep) == STREAMING_OK);
    assert(state.live == 0 && state.calls == 1);
}
