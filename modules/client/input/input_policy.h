#ifndef STREAMING_INPUT_POLICY_H
#define STREAMING_INPUT_POLICY_H
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* client-input-policy/1. All flags are 0/1. The library exports a static
 * immutable table, with concurrent non-blocking, stateless callbacks.
 * The app owns all device handles, timers, held state and delivery. */
typedef struct {
    uint64_t held_ns; /* UINT64_MAX if no hold is active */
    uint32_t buttons, mapped; /* GameStream flags before and after face mapping */
    int16_t lx, ly;
    uint8_t enabled, mouse; /* user opted in to emulation, current mode */
} StreamingInputFrame;

typedef struct {
    int16_t x, y;
    uint8_t hold, mouse, left, right, stats;
} StreamingInputMotion;

typedef struct {
    uint16_t low, high, duration_ms;
} StreamingInputMotors;

typedef struct {
    uint32_t version, size; /* 1, sizeof(StreamingInputPolicy) */
    uint8_t (*disconnect)(uint32_t buttons); /* per device, before mapping */
    StreamingInputMotion (*controller)(StreamingInputFrame frame);
    /* Ctrl+Alt+Shift and SDL2 keycode. Return an ASCII action code:
     * z capture, x fullscreen, d minimize, m pointer mode, c cursor,
     * l region, k keyboard grab, v paste. Zero leaves the key unbound. */
    uint8_t (*shortcut)(int32_t key);
    /* SDL buttons 1..5 to GameStream buttons 1..5. Zero ignores an event. */
    uint8_t (*button)(uint8_t button, uint8_t swap);
    int8_t (*wheel)(int32_t value, uint8_t reverse);
    /* kind 1 rumble, 2 trigger motors, 5 local pulse. Stops bypass this
     * callback. The host caps local pulse duration at the request or 250 ms. */
    StreamingInputMotors (*motors)(uint32_t kind, uint16_t low, uint16_t high,
                                   uint16_t duration_ms);
    /* 48 kHz stereo, signed S16 left in bits 0..15, right in 16..31.
     * Frame index is relative to this packet. Zeroed channels stay silent. */
    uint32_t (*waveform)(uint32_t sequence, uint16_t index, uint32_t frame);
} StreamingInputPolicy;

const StreamingInputPolicy *streaming_input_policy_v1(void);

#ifdef __cplusplus
}
#endif
#endif
