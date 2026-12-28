// Exercise focused event tails, per-key dispatch, layer/watch flags and pulses.
#include "provider_extensions.h"
#include <stdlib.h>
static void *start(const StreamingOpenV1 *info) {
    (void)info;
    return calloc(1, sizeof(uint32_t));
}
static void reset(void *ctx) { *(uint32_t *)ctx = 0; }
static int32_t map(void *ctx, const StreamingFocusedEventV1 *e, StreamingInputReportV1 *reports, uint32_t count) {
    if (!count) return -1;
    if (e->base.flags & STREAMING_INPUT_WATCH) {
        *(uint32_t *)ctx += 1;
        return 0;
    }
    reports[0] = (StreamingInputReportV1){
        .base = {STREAMING_SEND_KEY, 0, (e->base.flags & STREAMING_INPUT_LAYER) ? 66 : 65, 1},
        .pointer_id = (uint32_t)e->now_us,
        .pressure = e->pressure,
    };
    return 1;
}
STREAMING_MEDIA_EXPORT int32_t streaming_poll_local_feedback_v1(void *ctx, uint64_t now, StreamingLocalFeedbackV1 *pulse) {
    *pulse = (StreamingLocalFeedbackV1){(uint16_t)*(uint32_t *)ctx, 42, (uint16_t)now};
    return 1;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMapperV1 table = {
        .base = {.version=1, .size=sizeof(table), .id="core.desktop-input.test",
            .contract="desktop-input/1", .open=start, .close=free, .reset=reset,
            .capabilities=STREAMING_EXTENDED_ROLE|STREAMING_LOCAL_FEEDBACK_SOURCE},
        .map=map
    };
    return &table.base;
}
