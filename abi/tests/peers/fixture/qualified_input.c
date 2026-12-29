// Private, device-free desktop-input/1 member of a signed INPUT01 package.
#include "media_provider.h"
#include <stdlib.h>

static void *start(const StreamingOpenV1 *info) {
    return info && !info->window ? calloc(1, 1) : NULL;
}

static void reset(void *context) { *(uint8_t *)context = 0; }

static int32_t desktop(void *context, const StreamingDesktopEventV1 *event,
                       StreamingDesktopReportV1 *out, uint32_t capacity) {
    if (!capacity) return -1;
    if ((event->kind != STREAMING_KEY_DOWN && event->kind != STREAMING_KEY_UP) ||
        event->code != 4) return STREAMING_DESKTOP_DEFAULT;
    uint8_t *held = context;
    uint8_t down = event->kind == STREAMING_KEY_DOWN;
    if (*held == down) return 0;
    *held = down;
    *out = (StreamingDesktopReportV1){STREAMING_SEND_KEY, event->modifiers, 66, down};
    return 1;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 table = {
        .version = STREAMING_MEDIA_ABI, .size = sizeof(table), .id = "core.desktop-input.qualified",
        .contract = "desktop-input/1", .open = start, .close = free, .reset = reset, .desktop = desktop,
    };
    return &table;
}
