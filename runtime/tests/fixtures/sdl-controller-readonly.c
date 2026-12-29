/* Trusted, one-shot capability / power diagnostic. No events are delivered to
 * an application and no sensor is enabled. No device names or identifiers.
 * Build separately with SDL2-compat or SDL3 to avoid symbol interposition. */
#define SDL_MAIN_HANDLED
#ifdef DIAG_SDL2
#include <SDL2/SDL.h>
#else
#include <SDL3/SDL.h>
#include <SDL3/SDL_main.h>
#endif
#include <stdio.h>

static void local_hints(void) {
    /* In particular avoid opening the vendor-specific HID drivers which can
     * configure enhanced reporting, LEDs or calibration at startup. Windows
     * diagnostics are deliberately limited to the standard XInput path. */
    const char *blocked[] = {
        "SDL_JOYSTICK_HIDAPI", "SDL_JOYSTICK_HIDAPI_PS3", "SDL_JOYSTICK_HIDAPI_PS4",
        "SDL_JOYSTICK_HIDAPI_PS5", "SDL_JOYSTICK_HIDAPI_XBOX", "SDL_JOYSTICK_HIDAPI_XBOX_ONE",
        "SDL_JOYSTICK_HIDAPI_XBOX_360", "SDL_JOYSTICK_HIDAPI_SWITCH", "SDL_JOYSTICK_HIDAPI_STEAM",
        "SDL_JOYSTICK_ALLOW_BACKGROUND_EVENTS", "SDL_JOYSTICK_RAWINPUT", "SDL_JOYSTICK_GAMEINPUT",
        "SDL_WINDOWS_GAMEINPUT", "SDL_JOYSTICK_WGI", "SDL_JOYSTICK_DIRECTINPUT",
        "SDL_DIRECTINPUT_ENABLED", NULL
    };
    for (int i = 0; blocked[i]; ++i) SDL_SetHintWithPriority(blocked[i], "0", SDL_HINT_OVERRIDE);
    SDL_SetHintWithPriority("SDL_XINPUT_ENABLED", "1", SDL_HINT_OVERRIDE);
}

int main(void) {
    SDL_SetMainReady();
    local_hints();
    int count = 0, opened = 0;
#ifdef DIAG_SDL2
    SDL_version version;
    SDL_GetVersion(&version);
    printf("SDL2 %u.%u.%u read-only capability and power probe\n",
           (unsigned)version.major, (unsigned)version.minor, (unsigned)version.patch);
    if (SDL_InitSubSystem(SDL_INIT_GAMECONTROLLER)) return 2;
    int total = SDL_NumJoysticks();
    if (total < 0) return 3;
    for (int i = 0; i < total; ++i) {
        if (!SDL_IsGameController(i)) continue;
        ++count;
        SDL_GameController *pad = SDL_GameControllerOpen(i);
        if (!pad) continue;
        ++opened;
        SDL_JoystickPowerLevel power = SDL_JoystickCurrentPowerLevel(SDL_GameControllerGetJoystick(pad));
        const char *level = "unknown";
        switch (power) {
        case SDL_JOYSTICK_POWER_WIRED: level = "wired"; break;
        case SDL_JOYSTICK_POWER_EMPTY: level = "empty"; break;
        case SDL_JOYSTICK_POWER_LOW: level = "low"; break;
        case SDL_JOYSTICK_POWER_MEDIUM: level = "medium"; break;
        case SDL_JOYSTICK_POWER_FULL: level = "full"; break;
        default: break;
        }
        printf("pad=%d type=%d power=%s touch_surfaces=%d gyro=%d accel=%d motors_cap=%d triggers_cap=%d\n",
               opened, (int)SDL_GameControllerGetType(pad), level,
               SDL_GameControllerGetNumTouchpads(pad),
               !!SDL_GameControllerHasSensor(pad, SDL_SENSOR_GYRO),
               !!SDL_GameControllerHasSensor(pad, SDL_SENSOR_ACCEL),
               !!SDL_GameControllerHasRumble(pad), !!SDL_GameControllerHasRumbleTriggers(pad));
        SDL_GameControllerClose(pad);
    }
#else
    printf("SDL3 version=%d read-only capability and power probe\n", SDL_GetVersion());
    if (!SDL_InitSubSystem(SDL_INIT_GAMEPAD)) return 2;
    SDL_JoystickID *ids = SDL_GetGamepads(&count);
    if (!ids || count < 0) return 3;
    for (int i = 0; i < count; ++i) {
        SDL_Gamepad *pad = SDL_OpenGamepad(ids[i]);
        if (!pad) continue;
        ++opened;
        int percent = -1;
        SDL_PowerState power = SDL_GetGamepadPowerInfo(pad, &percent);
        const char *state = "unknown";
        switch (power) {
        case SDL_POWERSTATE_ON_BATTERY: state = "on-battery"; break;
        case SDL_POWERSTATE_NO_BATTERY: state = "no-battery"; percent = -1; break;
        case SDL_POWERSTATE_CHARGING: state = "charging"; break;
        case SDL_POWERSTATE_CHARGED: state = "charged"; break;
        default: percent = -1; break;
        }
        if (percent < 0 || percent > 100) percent = -1;
        SDL_PropertiesID properties = SDL_GetGamepadProperties(pad);
        printf("pad=%d type=%d power=%s SDL_percent_or_minus_one=%d touch_surfaces=%d gyro=%d accel=%d motors_cap=%d triggers_cap=%d\n",
               opened, (int)SDL_GetGamepadType(pad), state, percent, SDL_GetNumGamepadTouchpads(pad),
               !!SDL_GamepadHasSensor(pad, SDL_SENSOR_GYRO), !!SDL_GamepadHasSensor(pad, SDL_SENSOR_ACCEL),
               !!SDL_GetBooleanProperty(properties, SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN, false),
               !!SDL_GetBooleanProperty(properties, SDL_PROP_GAMEPAD_CAP_TRIGGER_RUMBLE_BOOLEAN, false));
        SDL_CloseGamepad(pad);
    }
    SDL_free(ids);
#endif
    SDL_Quit();
    printf("mapped=%d readable=%d\n", count, opened);
    return opened == count ? 0 : 4;
}
