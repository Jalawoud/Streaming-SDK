#ifndef STREAMING_DESKTOP_INPUT_V1_H
#define STREAMING_DESKTOP_INPUT_V1_H
#include <stdint.h>

enum {
    STREAMING_DESKTOP_KEY = 0,
    STREAMING_DESKTOP_BUTTON = 1,
    STREAMING_DESKTOP_MOTION = 2,
    STREAMING_DESKTOP_WHEEL = 3
};

/* Key code is a Win32 VK. Mouse buttons are left, middle, right, X1, X2
 * numbered 1..5. Motion is relative. Wheel x/y are horizontal/vertical
 * displacements in 1/120 detents. Unused fields are zero. */
typedef struct {
    uint8_t kind;
    uint8_t down;
    uint16_t code;
    int32_t x;
    int32_t y;
} streaming_desktop_event_v1;

#ifdef __cplusplus
extern "C" {
#endif
#ifdef _WIN32
__declspec(dllexport)
#endif
/* The read-only record is valid until return. Return accepted OS event count:
 * one for key, button or motion, one per nonzero wheel axis. Zero on failure.
 * The host may submit concurrently for separate viewers on the same desktop. */
uint32_t streaming_desktop_input_v1(const streaming_desktop_event_v1 *event);
#ifdef __cplusplus
}
#endif
#endif
