#include "input_policy.h"

static uint8_t disconnect(uint32_t buttons) { return buttons == 1; }
static StreamingInputMotion controller(StreamingInputFrame frame) {
    StreamingInputMotion result = {0};
    if (frame.enabled && !frame.mouse && frame.held_ns == 800000000 && frame.buttons == 0x1000) {
        result.x = frame.lx / 1000;
        result.y = frame.ly / 1000;
        result.mouse = 1;
    }
    return result;
}
static uint8_t shortcut(int32_t key) { return key == 'z' ? 'm' : 0; }
static uint8_t button(uint8_t id, uint8_t swap) { return id == 1 && swap ? 4 : 0; }
static int8_t wheel(int32_t value, uint8_t reverse) { return value == 9 && !reverse ? 8 : 0; }
static StreamingInputMotors motors(uint32_t kind, uint16_t low, uint16_t high, uint16_t duration) {
    StreamingInputMotors result = {low + 1, high + 1, kind == 5 ? 500 : duration};
    return result;
}

static uint32_t waveform(uint32_t sequence, uint16_t index, uint32_t frame) {
    return sequence == 42 ? frame + 0x00010001u + index : frame;
}

const StreamingInputPolicy *streaming_input_policy_v1(void) {
    static const StreamingInputPolicy table = {
#ifdef SHORT_TABLE
        1, 8,
#else
        1, sizeof(StreamingInputPolicy),
#endif
        disconnect, controller, shortcut, button, wheel, motors, waveform
    };
    return &table;
}
