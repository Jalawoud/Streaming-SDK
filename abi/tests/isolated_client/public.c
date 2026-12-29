/* A C caller linked to the embedded owner. No endpoint crosses a process. */
#include "../../include/streaming.h"
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(condition) do { if (!(condition)) abort(); } while (0)
#define SPAN(s) ((streaming_bytes){(const uint8_t *)(s), sizeof(s) - 1})

struct local_peer {
    streaming_endpoint *handle;
    atomic_uint refs, calls, busy;
};

static int same(streaming_bytes a, streaming_bytes b) {
    return a.len == b.len && !memcmp(a.data, b.data, b.len);
}

static void retain(void *opaque) { ++((struct local_peer *)opaque)->refs; }
static void release(void *opaque) { --((struct local_peer *)opaque)->refs; }

static void unexpected(void *unused, streaming_bytes result) { abort(); }
static void diagnostic(void *count, streaming_bytes result) {
    CHECK(result.len && result.data);
    ++*(unsigned *)count;
}
static void expect(void *opaque, streaming_bytes result) {
    streaming_bytes *wanted = opaque;
    CHECK(wanted->data && same(result, *wanted));
    wanted->data = NULL;
}

static int32_t invoke(void *opaque, streaming_bytes name, streaming_bytes input,
                      streaming_write reply, void *writer) {
    struct local_peer *peer = opaque;
    CHECK(peer->refs == 1 && same(name, SPAN("invoke")));
    peer->busy = streaming_call_v1(peer->handle, SPAN("echo"), input, unexpected, NULL);
    CHECK(peer->busy == STREAMING_BUSY && streaming_close_v1(peer->handle) == STREAMING_BUSY);
    ++peer->calls;
    reply(writer, input);
    /* These two are handled peer statuses. No foreign stack unwinds. */
    if (same(input, SPAN("failed"))) return STREAMING_FAILED;
    if (same(input, SPAN("contained"))) return STREAMING_PANIC;
    return STREAMING_OK;
}

static int32_t request(struct local_peer *peer, streaming_bytes data) {
    streaming_bytes wanted = data;
    int32_t status = streaming_call_v1(peer->handle, SPAN("invoke"), data, expect, &wanted);
    CHECK(wanted.data == NULL);
    return status;
}

/* Return observed version, invalid, unsupported, failed, panic, busy and OK.
 * The caller compares the exact numeric wire values independently. */
void fixture_public(uint32_t observed[7]) {
    struct local_peer state = {0};
    unsigned diagnostics = 0;
    streaming_peer peer = {2, sizeof peer, &state, invoke, retain, release};
    observed[0] = streaming_abi_version();
    CHECK(observed[0] == STREAMING_ABI_V1);
    observed[1] = streaming_open_v1(SPAN("bridge"), SPAN(""), &peer, &state.handle,
                                    diagnostic, &diagnostics);
    CHECK(observed[1] == STREAMING_INVALID && !state.handle && !state.refs && diagnostics == 1);
    peer.version = STREAMING_ABI_V1;
    observed[2] = streaming_open_v1(SPAN("missing"), SPAN(""), &peer, &state.handle,
                                    diagnostic, &diagnostics);
    CHECK(observed[2] == STREAMING_UNSUPPORTED && !state.handle && !state.refs && diagnostics == 2);
    CHECK(streaming_open_v1(SPAN("bridge"), SPAN(""), &peer, &state.handle,
                            unexpected, NULL) == STREAMING_OK);
    CHECK(state.handle && state.refs == 1);
    observed[3] = request(&state, SPAN("failed"));
    observed[4] = request(&state, SPAN("contained"));
    observed[6] = request(&state, SPAN("a\0b\xff"));
    observed[5] = state.busy;
    CHECK(observed[3] == STREAMING_FAILED && observed[4] == STREAMING_PANIC);
    CHECK(observed[6] == STREAMING_OK && state.calls == 3);
    CHECK(streaming_close_v1(state.handle) == STREAMING_OK && !state.refs);
}
