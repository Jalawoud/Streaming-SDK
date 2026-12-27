#include "../desktop_input.h"
_Static_assert(sizeof(streaming_desktop_event_v1) == 12, "v1 ABI");

uint32_t streaming_desktop_input_v1(const streaming_desktop_event_v1 *event) {
    switch (event->kind) {
    case STREAMING_DESKTOP_KEY:
        return event->code == 65 && event->down <= 1;
    case STREAMING_DESKTOP_BUTTON:
        return event->code == 5 && event->down == 1;
    case STREAMING_DESKTOP_MOTION:
        return event->x == -12 && event->y == 34;
    case STREAMING_DESKTOP_WHEEL:
        return event->x == -120 && event->y == 120 ? 2 : 1;
    default:
        return 0;
    }
}
