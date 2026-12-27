#include "streaming_resources.h"
#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

static atomic_int refs;

static void retain(void *ctx) { (void)ctx; atomic_fetch_add(&refs, 1); }
static void release(void *ctx) { (void)ctx; atomic_fetch_sub(&refs, 1); }

static streaming_bytes text(const char *s) {
    return (streaming_bytes){(const uint8_t *)s, strlen(s)};
}

static streaming_bytes request(const char *name, uint8_t *data, size_t size) {
    FILE *file = fopen(name, "rb");
    assert(file);
    size_t n = fread(data, 1, size, file);
    assert(n < size && feof(file));
    fclose(file);
    return (streaming_bytes){data, n};
}

static void emit(void *ctx, streaming_bytes result) {
    (void)ctx;
    if (result.len) assert(fwrite(result.data, 1, result.len, stdout) == result.len);
}

int main(int argc, char **argv) {
    assert(argc > 2);
    uint8_t data[1024];
    streaming_endpoint *ep = NULL;
    assert(streaming_open_v1(text("portable"), request("config", data, sizeof data),
                             NULL, &ep, emit, NULL) == STREAMING_OK);
    streaming_resource slot = {STREAMING_ABI_V1, sizeof slot, text("portable.library"),
        argv[1], strlen(argv[1]), NULL, retain, release};
    assert(streaming_bind_v1(ep, text("module"), &slot, emit, NULL) == STREAMING_OK);
    for (int i = 2; i < argc; ++i) {
        assert(streaming_call_v1(ep, text(argv[i]), request(argv[i], data, sizeof data),
                                 emit, NULL) == STREAMING_OK);
        if (!strcmp(argv[i], "load")) {
            assert(streaming_bind_v1(ep, text("module"), NULL, emit, NULL) == STREAMING_OK);
            assert(refs == 1);
        }
    }
    assert(!refs);
    assert(streaming_close_v1(ep) == STREAMING_OK);
    return 0;
}
