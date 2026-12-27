#include "../launcher_input.h"

static int frame;
static void *begin(void) {
    frame = 0;
    return &frame;
}
static int32_t poll(void *ctx, StreamingPadReport report, void *user) {
    int pressed = (*(int *)ctx)++ > 0;
    report(user, 42, STREAMING_PAD_NINTENDO, pressed << STREAMING_PAD_SOUTH);
#ifdef BAD_POLL
    return 0;
#else
    return 1;
#endif
}
static void suspend(void *ctx, uint32_t playback) {
    if (playback) *(int *)ctx = 0;
}
static void finish(void *ctx) { (void)ctx; }
static uint32_t action(uint32_t family, uint32_t pressed) {
    return (family == STREAMING_PAD_NINTENDO && pressed == (1u << STREAMING_PAD_SOUTH))
        ? 1u << STREAMING_PAD_EAST : 0;
}
#ifndef ABI
#define ABI 1
#endif
const StreamingLauncherInputV1 *streaming_launcher_input_v1(void) {
    static const StreamingLauncherInputV1 api = {
        ABI, sizeof(StreamingLauncherInputV1), begin, poll, suspend, finish, action
    };
    return &api;
}
