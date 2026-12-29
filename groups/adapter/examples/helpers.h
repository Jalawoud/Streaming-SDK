/* Shared source helpers. Each library has its own instance and depends
 * only on libc and the public peer header. */
#ifndef EXAMPLE_PEER_HELPERS_H
#define EXAMPLE_PEER_HELPERS_H
#include "streaming_peer.h"
#include <string.h>
#include <stdio.h>

#define TEXT(s) ((StreamingPeerBytes){(const uint8_t *)(s), sizeof(s)-1})
#define STATUS_TOPIC TEXT("example.status")

static inline int matches(StreamingPeerBytes view, const char *name) {
    return view.size == strlen(name) && !memcmp(view.data, name, view.size);
}

static inline int number(StreamingPeerBytes view, int max) {
    if (!view.size || view.size > 3 || (view.size != 1 && view.data[0] == '0'))
        return -1;
    int n = 0;
    for (size_t i = 0; i < view.size; ++i) {
        if (view.data[i] < '0' || view.data[i] > '9') return -1;
        n = n * 10 + view.data[i] - '0';
    }
    return n > max ? -1 : n;
}

static inline StreamingPeerStatus invalid(StreamingPeerOutcome *out) {
    out->action = STREAMING_PEER_FAILURE;
    strcpy(out->reason, "The request did not match this operation's input schema");
    strcpy(out->effect, "No result was produced");
    return STREAMING_PEER_INVALID;
}

static inline StreamingPeerStatus reply(StreamingPeerBuffer *out, StreamingPeerOutcome *why,
                                        StreamingPeerBytes data) {
    if (!data.size || data.size > out->capacity) return invalid(why);
    memcpy(out->data, data.data, data.size);
    out->size = data.size;
    why->action = STREAMING_PEER_FULFILLED;
    return STREAMING_PEER_OK;
}

static inline StreamingPeerStatus emit(StreamingPeerBuffer *out, StreamingPeerOutcome *why, int n) {
    char digits[16];
    if (n < 0) return reply(out, why, TEXT("null"));
    int size = snprintf(digits, sizeof digits, "%d", n);
    if (size <= 0 || (size_t)size >= sizeof digits) return invalid(why);
    return reply(out, why, (StreamingPeerBytes){(const uint8_t *)digits, (size_t)size});
}

/* A direct operator call can inspect up to 256 test bytes. Exercise the
 * explicit read permission separately from event and method permissions. */
static inline StreamingPeerStatus read_input(const StreamingPeerHostV1 *host,
                                              StreamingPeerBuffer *out, StreamingPeerOutcome *why) {
    uint8_t bytes[256];
    StreamingPeerBuffer file = {bytes, sizeof bytes, 0};
    if (host->read_file(TEXT("input"), &file) != STREAMING_PEER_OK)
        return reply(out, why, TEXT("null"));
    static const uint8_t digits[] = "0123456789abcdef";
    uint8_t hex[sizeof bytes * 2 + 2];
    hex[0] = '"';
    for (size_t i = 0; i < file.size; ++i) {
        hex[i*2 + 1] = digits[bytes[i] >> 4];
        hex[i*2 + 2] = digits[bytes[i] & 15];
    }
    hex[file.size * 2 + 1] = '"';
    return reply(out, why, (StreamingPeerBytes){hex, file.size * 2 + 2});
}

/* Both plugins use the same key. Independent activations see only their
 * own store. Shared library units cannot request private storage. */
static inline StreamingPeerStatus recall(const StreamingPeerHostV1 *host,
                                         StreamingPeerBuffer *out, StreamingPeerOutcome *why) {
    uint8_t data[3];
    StreamingPeerBuffer saved = {data, sizeof data, 0};
    if (host->state_get(TEXT("value"), &saved) != STREAMING_PEER_OK)
        return reply(out, why, TEXT("null"));
    return emit(out, why, number((StreamingPeerBytes){data, saved.size}, 100));
}
#endif
