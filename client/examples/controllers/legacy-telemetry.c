/* Legacy controller-source/1 provider with an opt-in telemetry export. */
#include "provider_extensions.h"
#include <SDL.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    SDL_GameController *pad;
    uint32_t token;
    uint8_t battery_state, battery_percent, battery_available;
} Context;

static void *open_provider(const StreamingOpenV1 *info) {
    return info && info->size >= sizeof(*info) ? calloc(1, sizeof(Context)) : NULL;
}

static void close_provider(void *opaque) {
    Context *context = opaque;
    if (!context) return;
    if (context->pad) SDL_GameControllerClose(context->pad);
    free(context);
}

static uint8_t trigger(SDL_GameController *pad, SDL_GameControllerAxis axis) {
    int value = SDL_GameControllerGetAxis(pad, axis);
    if (value < 0) value = 0;
    return (uint8_t)((value * 255 + 16383) / 32767);
}

static int32_t controllers(void *opaque, StreamingControllerV1 *out, uint32_t capacity) {
    Context *context = opaque;
    if (!context || !out || !capacity) return 0;
    SDL_GameControllerUpdate();
    if (!context->pad || !SDL_GameControllerGetAttached(context->pad)) {
        if (context->pad) SDL_GameControllerClose(context->pad);
        context->pad = NULL;
        for (int i = 0; i < SDL_NumJoysticks(); ++i) {
            if (SDL_JoystickIsVirtual(i) != SDL_TRUE || !SDL_IsGameController(i)) continue;
            context->pad = SDL_GameControllerOpen(i);
            if (context->pad) break;
        }
    }
    if (!context->pad || !SDL_GameControllerGetAttached(context->pad)) return 0;
    StreamingPadV1 state = {0};
    static const struct { SDL_GameControllerButton button; uint32_t flag; } buttons[] = {
        {SDL_CONTROLLER_BUTTON_A, 0x1000}, {SDL_CONTROLLER_BUTTON_B, 0x2000},
        {SDL_CONTROLLER_BUTTON_X, 0x4000}, {SDL_CONTROLLER_BUTTON_Y, 0x8000},
        {SDL_CONTROLLER_BUTTON_BACK, 0x0020}, {SDL_CONTROLLER_BUTTON_START, 0x0010},
        {SDL_CONTROLLER_BUTTON_LEFTSTICK, 0x0040}, {SDL_CONTROLLER_BUTTON_RIGHTSTICK, 0x0080},
        {SDL_CONTROLLER_BUTTON_LEFTSHOULDER, 0x0100}, {SDL_CONTROLLER_BUTTON_RIGHTSHOULDER, 0x0200},
        {SDL_CONTROLLER_BUTTON_DPAD_UP, 0x0001}, {SDL_CONTROLLER_BUTTON_DPAD_DOWN, 0x0002},
        {SDL_CONTROLLER_BUTTON_DPAD_LEFT, 0x0004}, {SDL_CONTROLLER_BUTTON_DPAD_RIGHT, 0x0008},
        {SDL_CONTROLLER_BUTTON_TOUCHPAD, 0x100000},
    };
    for (size_t i = 0; i < sizeof(buttons) / sizeof(buttons[0]); ++i)
        if (SDL_GameControllerGetButton(context->pad, buttons[i].button))
            state.buttons |= buttons[i].flag;
    state.lt = trigger(context->pad, SDL_CONTROLLER_AXIS_TRIGGERLEFT);
    state.rt = trigger(context->pad, SDL_CONTROLLER_AXIS_TRIGGERRIGHT);
    state.lx = SDL_GameControllerGetAxis(context->pad, SDL_CONTROLLER_AXIS_LEFTX);
    state.ly = SDL_GameControllerGetAxis(context->pad, SDL_CONTROLLER_AXIS_LEFTY);
    state.rx = SDL_GameControllerGetAxis(context->pad, SDL_CONTROLLER_AXIS_RIGHTX);
    state.ry = SDL_GameControllerGetAxis(context->pad, SDL_CONTROLLER_AXIS_RIGHTY);
    out[0] = (StreamingControllerV1){.state = state, .family = 0};
    return 1;
}

static int32_t battery(void *opaque, uint8_t *state, uint8_t *percent) {
    Context *context = opaque;
    if (!context || !state || !percent || !context->token || !context->battery_available) return 0;
    *state = context->battery_state;
    *percent = context->battery_percent;
    return 1;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingControllerMediaV1 api = {
        .base = {
            .version = STREAMING_MEDIA_ABI,
            .size = sizeof(StreamingControllerMediaV1),
            .id = "core.controller-source.legacy-telemetry",
            .contract = "controller-source/1",
            .capabilities = STREAMING_CONTROLLER_BATTERY,
            .open = open_provider,
            .close = close_provider,
            .controllers = controllers,
        },
        .battery = battery,
    };
    return &api.base;
}

/* Rebuild this provider to opt in. Older binaries do not export this symbol. */
STREAMING_MEDIA_EXPORT void streaming_pad_telemetry_v1(
    void *opaque, const StreamingPadSnapshotV1 *samples, uint32_t count) {
    Context *context = opaque;
    if (!context) return;
    context->token = 0;
    context->battery_state = 0;
    context->battery_percent = 255;
    context->battery_available = 0;
    if (!samples || count > 16) return;
    for (uint32_t i = 0; i < count; ++i) {
        const StreamingPadSnapshotV1 *sample = &samples[i];
        if (!sample->token || sample->slot != 0 || !(sample->capabilities & STREAMING_PAD_POWER)) continue;
        context->token = sample->token;
        context->battery_state = sample->battery_state;
        context->battery_percent = sample->battery_percent;
        context->battery_available = 1;
        break;
    }
}
