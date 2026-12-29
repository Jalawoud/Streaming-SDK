/* Qualification fixture only. SDL2-compat shares its joystick list with
 * SDL3, whose virtual API can supply actual touch and sensor events. */
#include <SDL3/SDL.h>

typedef struct {
    SDL_Joystick *stick;
    SDL_JoystickID id;
    Uint32 motors, triggers, light;
    bool sensors;
} Device;

static Device devices[2];

static bool rumble(void *data, Uint16 low, Uint16 high) {
    ((Device *)data)->motors = ((Uint32)low << 16) | high;
    return true;
}
static bool triggers(void *data, Uint16 low, Uint16 high) {
    ((Device *)data)->triggers = ((Uint32)low << 16) | high;
    return true;
}
static bool light(void *data, Uint8 red, Uint8 green, Uint8 blue) {
    ((Device *)data)->light = ((Uint32)red << 16) | ((Uint32)green << 8) | blue;
    return true;
}
static bool sensors(void *data, bool enabled) {
    ((Device *)data)->sensors = enabled;
    return true;
}

static bool attach(Device *d, unsigned index, bool dual) {
    static const SDL_VirtualJoystickTouchpadDesc surfaces[] = {
        {.nfingers = 2}, {.nfingers = 2}
    };
    static const SDL_VirtualJoystickSensorDesc motion[] = {
        {SDL_SENSOR_ACCEL, 250.0f}, {SDL_SENSOR_GYRO, 250.0f}
    };
    SDL_VirtualJoystickDesc desc;
    SDL_INIT_INTERFACE(&desc);
    desc.name = "SDK virtual controller";
    desc.type = SDL_JOYSTICK_TYPE_GAMEPAD;
    desc.vendor_id = dual ? 0x28de : 0x054c;
    desc.product_id = dual ? 0x1302 : 0x0ce6;
    desc.naxes = SDL_GAMEPAD_AXIS_COUNT;
    desc.nbuttons = SDL_GAMEPAD_BUTTON_COUNT;
    desc.touchpads = surfaces;
    desc.ntouchpads = dual ? 2 : 1;
    desc.sensors = motion;
    desc.nsensors = 2;
    desc.userdata = d;
    desc.SetLED = light;
    desc.Rumble = rumble;
    desc.RumbleTriggers = triggers;
    desc.SetSensorsEnabled = sensors;
    d->id = SDL_AttachVirtualJoystick(&desc);
    d->stick = SDL_OpenJoystick(d->id);
    return d->stick &&
        SDL_SetJoystickVirtualButton(d->stick, index ? SDL_GAMEPAD_BUTTON_EAST : SDL_GAMEPAD_BUTTON_SOUTH, true) &&
        SDL_SetJoystickVirtualAxis(d->stick, SDL_GAMEPAD_AXIS_LEFT_TRIGGER, -32768);
}

Uint32 virtual_pad(unsigned index, unsigned action) {
    Device *d = &devices[index];
    const float spin[3] = {0.25f, -0.50f, 1.0f};
    const float gravity[3] = {0.0f, 9.81f, 0.125f};
    switch (action) {
    case 0:
        if (d->stick) SDL_CloseJoystick(d->stick);
        if (d->id) SDL_DetachVirtualJoystick(d->id);
        SDL_zero(*d);
        return 1;
    case 1: return !d->id && attach(d, index, false);
    case 2: return SDL_SetJoystickVirtualAxis(d->stick, SDL_GAMEPAD_AXIS_LEFT_TRIGGER, 32767) &&
                   SDL_SetJoystickVirtualTouchpad(d->stick, 0, 0, true, 0.75f, 0.25f, 0.625f);
    case 3: return SDL_SendJoystickVirtualSensorData(d->stick, SDL_SENSOR_GYRO, SDL_GetTicksNS(), spin, 3) &&
                   SDL_SendJoystickVirtualSensorData(d->stick, SDL_SENSOR_ACCEL, SDL_GetTicksNS(), gravity, 3);
    case 4: return d->motors;
    case 5: return d->triggers;
    case 6: return d->sensors;
    case 7: return SDL_SetJoystickVirtualTouchpad(d->stick, 0, 0, false, 0.75f, 0.25f, 0.0f);
    case 8: return !d->id && attach(d, index, true);
    case 9: return SDL_SetJoystickVirtualTouchpad(d->stick, 1, 1, true, 0.125f, 0.875f, 0.5f);
    case 10: return SDL_SetJoystickVirtualTouchpad(d->stick, 1, 1, false, 0.125f, 0.875f, 0.0f);
    case 11: return SDL_SetJoystickVirtualAxis(d->stick, SDL_GAMEPAD_AXIS_LEFTX, 1638) &&
                    SDL_SetJoystickVirtualAxis(d->stick, SDL_GAMEPAD_AXIS_RIGHTX, 16384);
    case 12: return SDL_SetJoystickVirtualAxis(d->stick, SDL_GAMEPAD_AXIS_LEFTX, -3277) &&
                    SDL_SetJoystickVirtualAxis(d->stick, SDL_GAMEPAD_AXIS_RIGHTX, -24576);
    case 13: return d->light;
    default: return 0;
    }
}
