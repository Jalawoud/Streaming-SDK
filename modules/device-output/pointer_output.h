#ifndef STREAMING_POINTER_OUTPUT_H
#define STREAMING_POINTER_OUTPUT_H

#include <stdint.h>
#ifdef _WIN32
#include <windows.h>
#endif

/* pointer-output/1. All coordinates and pressure are normalized to 0..65535.
 * Absent rotation and tilt use UINT16_MAX and UINT8_MAX respectively.
 * Bounds are left, top, right (exclusive), bottom (exclusive) in screen pixels.
 * kind: 0 mouse, 1 touch, 2 pen. phase: 0 hover, 1 down, 2 up, 3 move,
 * 4 cancel, 5 buttons, 6 leave, 7 cancel all. tracking: -2 unchanged,
 * -1 released or a nonnegative Linux tracking ID. */
typedef struct {
    int32_t bounds[4];
    uint16_t x, y, pressure, rotation, major, minor, primary_x, primary_y;
    int32_t tracking;
    uint8_t kind, phase, touching, eraser, buttons, tilt, slot, primary;
} StreamingPointerRequest;

#ifdef _WIN32
typedef struct {
    POINT point;
    POINTER_TYPE_INFO record;
} StreamingPointerResponse;
#else
typedef struct {
    uint16_t kind, code;
    int32_t value;
} StreamingPointerEvent;
typedef struct {
    uint32_t count;
    StreamingPointerEvent events[16];
} StreamingPointerResponse;
#endif
#ifdef __cplusplus
extern "C" {
#endif
/* Return zero on success. The caller owns both buffers throughout the call.
 * Do not retain addresses, inject events or alter device state. */
int32_t streaming_pointer_output_v1(const StreamingPointerRequest *, StreamingPointerResponse *);
#ifdef __cplusplus
}
#endif
#endif
