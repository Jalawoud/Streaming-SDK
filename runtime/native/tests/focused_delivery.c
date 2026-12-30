// Synthetic desktop-input/1 binding. It sees only normalized, focused events.
#include "provider_extensions.h"
#include <string.h>

static int token;
static void *start(const StreamingOpenV1 *v) {
    return v && !v->window ? &token : NULL;
}
static void clear(void *p) { (void)p; }

static int32_t map(void *p, const StreamingFocusedEventV1 *e,
                   StreamingInputReportV1 *out, uint32_t capacity) {
    if (p != &token || !e || !out || !capacity) return -1;
    const StreamingDesktopEventV1 *v = &e->base;
    if (v->kind == STREAMING_FOCUSED_POLL) return 0;
    if (!v->width || !v->height || v->flags) return -1;
    if (v->kind == STREAMING_MOUSE_MOVE && v->dx == 3 && v->dy == -7) {
        *out = (StreamingInputReportV1){
            .base={STREAMING_SEND_RELATIVE, 0, 2 * v->dx, -v->dy}};
        return 1;
    }
    if (v->kind != STREAMING_KEY_DOWN && v->kind != STREAMING_KEY_UP)
        return STREAMING_DESKTOP_DEFAULT;
    const int down = v->kind == STREAMING_KEY_DOWN;
    // Ctrl+H, Ctrl+I, Ctrl+J and Ctrl+K explicitly select a local state.
    if (v->code >= 11 && v->code <= 14 && v->modifiers == 2) {
        if (!down) return 0;
        static const int32_t actions[] = {STREAMING_LOCAL_SHOW_STATS, STREAMING_LOCAL_HIDE_STATS,
                                          STREAMING_LOCAL_WINDOWED, STREAMING_LOCAL_BORDERLESS};
        *out = (StreamingInputReportV1){.base={STREAMING_LOCAL_ACTION, 0, actions[v->code - 11], 0}};
        return 1;
    }
    // USB scancodes A=4, M=16. A becomes Z. Ctrl+M is local. M is unchanged.
    if (v->code == 16 && v->modifiers == 2) {
        if (!down) return 0;
        *out = (StreamingInputReportV1){
            .base={STREAMING_LOCAL_ACTION, 0, STREAMING_LOCAL_STATS, 0}};
        return 1;
    }
    if ((v->code != 4 && v->code != 16) || v->modifiers)
        return STREAMING_DESKTOP_DEFAULT;
    *out = (StreamingInputReportV1){
        .base={STREAMING_SEND_KEY, 0, v->code == 4 ? 90 : 77, down}};
    return 1;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingMapperV1 provider = {
        {.version=1, .size=sizeof(provider), .contract="desktop-input/1",
         .id="core.desktop-input.delivery", .capabilities=STREAMING_EXTENDED_ROLE,
         .open=start, .close=clear, .reset=clear}, map};
    return !strcmp(contract, provider.base.contract) ? &provider.base : NULL;
}
