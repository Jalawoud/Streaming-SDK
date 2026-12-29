// Pure focused input and local feedback, independent of SDL, devices or files.
#include "provider_extensions.h"
#include <string.h>

static int active;
static void *start(const StreamingOpenV1 *info) { return info && !info->window ? &active : NULL; }
static void reset(void *p) { *(int *)p = 0; }

static int32_t motion(void *p, const StreamingDesktopEventV1 *v,
                      StreamingDesktopReportV1 *out, uint32_t capacity) {
    if (v->kind != STREAMING_MOUSE_MOVE) return STREAMING_DESKTOP_DEFAULT;
    if (v->flags || v->width != 1280 || v->height != 720 || v->dx != 3 || v->dy != -7 ||
        capacity != 4) return -1;
    out[0] = (StreamingDesktopReportV1){STREAMING_SEND_RELATIVE, 0, v->dx * 2, v->dy};
    *(int *)p = 1;
    return 1;
}
#ifdef STREAMING_MAPPER_FIXTURE
static int32_t mapping(void *p, const StreamingFocusedEventV1 *v,
                       StreamingInputReportV1 *out, uint32_t capacity) {
    // Private test events only. No generated reports go to a device.
    if (v->now_us >= 501 && v->now_us <= 510) {
        static const uint32_t kinds[] = {STREAMING_KEY_DOWN, STREAMING_KEY_UP,
            STREAMING_MOUSE_DOWN, STREAMING_MOUSE_UP, STREAMING_MOUSE_MOVE,
            STREAMING_MOUSE_WHEEL, STREAMING_TOUCH_DOWN, STREAMING_TOUCH_UP,
            STREAMING_TOUCH_MOVE, STREAMING_FOCUSED_POLL};
        static const uint32_t flags[] = {STREAMING_INPUT_WATCH, 0, STREAMING_SWAP_BUTTONS,
            STREAMING_SWAP_BUTTONS, STREAMING_INPUT_LAYER | STREAMING_ABSOLUTE_POINTER,
            STREAMING_REVERSE_SCROLL, STREAMING_TRACKPAD, STREAMING_TRACKPAD,
            STREAMING_TRACKPAD, 0};
        static const StreamingDesktopReportV1 reports[] = {
            {STREAMING_SEND_KEY, 0, 65, 1}, {STREAMING_SEND_BUTTON, 0, 2, 0},
            {STREAMING_SEND_RELATIVE, 0, 12, -25}, {STREAMING_SEND_ABSOLUTE, 0, 15, 11},
            {STREAMING_SEND_SCROLL, 0, -5, 21}, {STREAMING_SEND_TOUCH, 0, 155, 322},
            {STREAMING_SEND_PEN, 0, 14, 23}, {STREAMING_SET_POINTER, 0, 1, 1},
            {STREAMING_LOCAL_ACTION, 0, STREAMING_LOCAL_STATS, 0},
            {STREAMING_PAD_BUTTONS, 0, 0x1000, 0}
        };
        size_t i = (size_t)v->now_us - 501;
        if (!capacity || v->base.kind != kinds[i] || v->base.flags != flags[i]) return -1;
        *out = (StreamingInputReportV1){.base = reports[i]};
        if (i == 5 || i == 6) {
            out->pointer_id = 72;
            out->phase = 1;
            out->pressure = v->pressure;
        }
        return 1;
    }
    if (v->now_us == 600) {
        static const int32_t actions[] = {STREAMING_LOCAL_STATS, STREAMING_LOCAL_OVERLAY,
            STREAMING_LOCAL_DISCONNECT, STREAMING_LOCAL_FULLSCREEN, STREAMING_LOCAL_MINIMIZE,
            STREAMING_LOCAL_CAPTURE, STREAMING_LOCAL_MOUSE_MODE, STREAMING_LOCAL_CURSOR,
            STREAMING_LOCAL_REGION, STREAMING_LOCAL_KEYBOARD_GRAB};
        if (capacity < 10 || v->base.kind != STREAMING_FOCUSED_POLL) return -1;
        for (unsigned i = 0; i < 10; ++i)
            out[i] = (StreamingInputReportV1){.base = {STREAMING_LOCAL_ACTION, 0, actions[i], 0}};
        return 10;
    }
    if (v->now_us != 420 || v->viewport.destination[2] != 0.75f || !v->contacts_supported)
        return -1;
    int n = motion(p, &v->base, &out->base, capacity);
    if (n != 1) return n;
    out[1] = (StreamingInputReportV1){.base={STREAMING_SEND_PEN,0,100,200},
        .pointer_id=72, .phase=1, .tool=2, .tilt=41, .pressure=v->pressure, .rotation=51};
    return 2;
}
#endif
STREAMING_MEDIA_EXPORT int32_t streaming_poll_local_feedback_v1(
    void *p, uint64_t now, StreamingLocalFeedbackV1 *v) {
    if (!now || !*(int *)p) return 0;
    *v = (StreamingLocalFeedbackV1){1001, 27, 10};
    return 1;
}
#define BASE .version=1, .contract="desktop-input/1", .open=start, .close=reset, .reset=reset
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    if (strcmp(contract, "desktop-input/1")) return NULL;
#ifdef STREAMING_MAPPER_FIXTURE
    static const StreamingMapperV1 mapper = {
        {BASE, .size=sizeof(mapper), .id="core.desktop-input.focused",
         .capabilities=STREAMING_LOCAL_FEEDBACK_SOURCE | STREAMING_EXTENDED_ROLE}, mapping};
    return &mapper.base;
#else
    static const StreamingMediaV1 desktop = {BASE, .size=sizeof(desktop),
        .id="core.desktop-input.legacy", .capabilities=STREAMING_LOCAL_FEEDBACK_SOURCE, .desktop=motion};
    return &desktop;
#endif
}
