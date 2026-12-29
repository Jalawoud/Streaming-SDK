// Exercise the original PCM path independently of SDL or a physical sink.
#include "media_provider.h"
#include <string.h>

static struct {
    int open, closed, samples;
} state;

static void *start(const StreamingOpenV1 *args) {
    if (!args || args->channels != 2 || args->rate != 48000 || args->window || state.open)
        return NULL;
    state.open = 1;
    state.samples = 0;
    return &state;
}
static void finish(void *p) {
    if (p == &state && state.open && state.samples == 1) {
        state.open = 0;
        ++state.closed;
    }
}
static void reset(void *p) {
    if (p == &state) state.samples = 0;
}
static int32_t pcm(void *p, const int16_t *bytes, uint32_t frames) {
    if (p != &state || !state.open || !bytes || frames != 2) return -1;
    const int16_t expected[] = {INT16_MIN, 23, (int16_t)state.closed, INT16_MAX};
    if (memcmp(bytes, expected, sizeof(expected))) return -1;
    if (state.samples) return 1;
    state.samples = 1;
    return 0;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingMediaV1 sink = {
        .version=1, .size=sizeof(sink), .contract="audio-output/1", .id="core.audio-output.pcm",
        .open=start, .close=finish, .reset=reset, .audio=pcm
    };
    return !strcmp(sink.contract, contract) ? &sink : NULL;
}
