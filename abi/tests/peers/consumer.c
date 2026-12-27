#include "streaming_resources.h"
#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>

static atomic_int refs, sequence;
static void retain(void *ctx) { ++*(atomic_int *)ctx; }
static void release(void *ctx) { --*(atomic_int *)ctx; }
static streaming_bytes text(const char *s) {
    return (streaming_bytes){(const uint8_t *)s, strlen(s)};
}

enum { MAX_FRAME = 8192 };
static streaming_bytes read_file(const char *name, int index, uint8_t *storage) {
    char path[64];
    int size = index < 0 ? snprintf(path, sizeof path, "%s", name)
                         : snprintf(path, sizeof path, "%s%d", name, index);
    assert(size >= 0 && (size_t)size < sizeof path);
    FILE *file = fopen(path, "rb");
    assert(file);
    size_t n = fread(storage, 1, MAX_FRAME, file);
    assert(feof(file) && n < MAX_FRAME);
    fclose(file);
    return (streaming_bytes){storage, n};
}

static void record(streaming_bytes method, streaming_bytes data) {
    assert(fwrite(method.data, 1, method.len, stdout) == method.len);
    printf(" %zu\n", data.len);
    if (data.len) assert(fwrite(data.data, 1, data.len, stdout) == data.len);
}

static void output(void *ctx, streaming_bytes data) {
    record(text(ctx), data);
}

static int32_t invoke(void *ctx, streaming_bytes method, streaming_bytes data,
                      streaming_write write, void *writer) {
    assert(ctx == &refs && refs == 1);
    record(method, data);
    uint8_t storage[MAX_FRAME];
    streaming_bytes reply = read_file("reply", sequence++, storage);
    if (method.len == strlen("hooks.enter.wrap") &&
        !memcmp(method.data, "hooks.enter.wrap", method.len)) {
        assert(streaming_service_v1(text("hooks.next"), data, output, "hooks.next") == STREAMING_OK);
    }
    write(writer, reply);
    return STREAMING_OK;
}

int main(int argc, char **argv) {
    assert(argc > 2);
    uint8_t storage[MAX_FRAME];
    streaming_peer peer = {STREAMING_ABI_V1, sizeof peer, &refs, invoke, retain, release};
    streaming_endpoint *ep = NULL;
    assert(streaming_open_v1(text(argv[1]), read_file("config", -1, storage), &peer,
                             &ep, output, "open") == STREAMING_OK);
    for (int i = 2; i < argc; ++i) {
        streaming_bytes input = read_file("request", i - 2, storage);
        assert(streaming_call_v1(ep, text(argv[i]), input, output, argv[i]) == STREAMING_OK);
    }
    assert(streaming_close_v1(ep) == STREAMING_OK);
    assert(!refs);
    return 0;
}
