#include "streaming.h"
#include <assert.h>
#include <string.h>
#define SPAN(s) ((streaming_bytes){(const uint8_t *)(s), sizeof(s) - 1})
#define EQ(s) (key.len == sizeof(s) - 1 && !memcmp(key.data, s, key.len))
static int refs = 0, cleanups = 0;
static void retain(void *ctx) {
    assert(ctx == &refs);
    ++refs;
}
static void release(void *ctx) {
    assert(ctx == &refs);
    --refs;
}
static void collect(void *ctx, streaming_bytes result) {
    const streaming_bytes *expected = ctx;
    assert(expected && expected->len == result.len);
    if (expected->len)
        assert(!memcmp(expected->data, result.data, result.len));
}
static int32_t invoke(void *ctx, streaming_bytes key, streaming_bytes input,
                      streaming_write write, void *writer) {
    assert(ctx == &refs && refs > 0);
    if (EQ("audio.open"))
        write(writer, SPAN("\0"));
    else if (EQ("audio.next_packet")) {
        assert(input.len == 8 && input.data[0] == 7);
        write(writer, SPAN("\1\141\0\0\0\0\0\0\0\0\377\1"));
    } else if (EQ("audio.edit.before")) {
        write(writer, SPAN(""));
    } else if (EQ("audio.edit.after")) {
        assert(input.len == 12 && input.data[10] == 255);
        write(writer, SPAN("\1\141\0\0\0\0\0\0\0\0\376\1"));
    } else {
        assert(EQ("audio.cleanup"));
        ++cleanups;
        write(writer, SPAN(""));
    }
    return STREAMING_OK;
}
int main(void) {
    streaming_peer peer = {1, sizeof(peer), &refs, invoke, retain, release};
    streaming_endpoint *audio = NULL;
    assert(streaming_open_v1(SPAN("audio"), SPAN("{\"hooks\":[\"edit\"]}"), &peer, &audio,
                             collect, NULL) == 0);
    streaming_bytes opened = SPAN("\0"), output = SPAN("\1\141\0\0\0\0\0\0\0\0\376\1");
    assert(streaming_call_v1(audio, SPAN("open"), SPAN(""), collect, &opened) == 0);
    assert(streaming_call_v1(audio, SPAN("next_packet"), SPAN("\7\0\0\0\0\0\0\0"), collect,
                             &output) == 0);
    assert(streaming_close_v1(audio) == 0);
    assert(refs == 0 && cleanups == 1);
}
