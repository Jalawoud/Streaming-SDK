// Synthetic host callbacks only. Never authorize a real capture device.
#include "streaming.h"
#include "streaming_catalog.h"
#include <stdatomic.h>
#include <assert.h>
#include <string.h>

#define BYTES(s) ((streaming_bytes){(const uint8_t *)(s), sizeof(s) - 1})
#define IS(s) (method.len == sizeof(s) - 1 && !memcmp(method.data, s, method.len))
#define CALL(key, bytes, expected) \
    assert(streaming_call_v1(sound, BYTES(key), BYTES(bytes), check, &BYTES(expected)) == STREAMING_OK)

static atomic_int refs, retired, checks, warnings;
static void retain(void *ctx) { ++*(atomic_int *)ctx; }
static void release(void *ctx) { --*(atomic_int *)ctx; }
static void check(void *ctx, streaming_bytes output) {
    const streaming_bytes *expected = ctx;
    assert(expected && output.len == expected->len);
    assert(!output.len || !memcmp(output.data, expected->data, output.len));
}
static int32_t invoke(void *ctx, streaming_bytes method, streaming_bytes input,
                      streaming_write write, void *writer) {
    assert(ctx == &refs && refs > 0);
    if (IS("sound.plan_active")) {
        check(&BYTES("{\"left_percent\":50,\"right_percent\":0}"), input);
        write(writer, checks++ ? BYTES("false") : BYTES("true"));
    } else if (IS("sound.diagnostic")) {
        ++warnings;
        write(writer, BYTES("diagnostic dropped"));
        return STREAMING_FAILED;
    } else if (IS("audio.open")) {
        write(writer, BYTES("\0"));
    } else if (IS("audio.next_packet")) {
        check(&BYTES("\7\0\0\0\0\0\0\0"), input);
        write(writer, BYTES("\1\52\0\0\0\0\0\0\0\370\377\376"));
    } else {
        assert(IS("audio.cleanup"));
        ++retired;
        write(writer, BYTES(""));
    }
    return STREAMING_OK;
}

int main(void) {
    streaming_peer peer = {1, sizeof(peer), &refs, invoke, retain, release};
    streaming_endpoint *sound = NULL;
    assert(streaming_open_v1(BYTES(STREAMING_DOMAIN_SOUND), BYTES("{}"), &peer, &sound, check, NULL) == STREAMING_OK);
    CALL(STREAMING_METHOD_SOUND_PROCESSING_OPEN, "{\"left_percent\":50,\"right_percent\":0}", "");
    CALL(STREAMING_METHOD_SOUND_PROCESSING_APPLY, "\0\200\377\177", "\0\300\0\0");
    CALL(STREAMING_METHOD_SOUND_PROCESSING_APPLY, "\0\200\377\177", "\0\200\377\177");
    CALL(STREAMING_METHOD_SOUND_PROCESSING_APPLY, "\0\200\377\177", "\0\200\377\177");
    assert(checks == 2 && warnings == 1);
    CALL(STREAMING_METHOD_SOUND_CLEANUP, "", "");
    CALL(STREAMING_METHOD_SOUND_CHECKED_OPEN, "", "\0");
    CALL(STREAMING_METHOD_SOUND_NEXT_PACKET, "\7\0\0\0\0\0\0\0", "\1\52\0\0\0\0\0\0\0\370\377\376");
    assert(streaming_close_v1(sound) == STREAMING_OK);
    assert(refs == 0 && retired == 1);
}
