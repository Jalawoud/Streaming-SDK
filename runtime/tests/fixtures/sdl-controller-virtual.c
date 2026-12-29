/* Dedicated virtual-only SDL2-compat -> SDL3 fixture. Its only inputs and
 * output signals belong to two private, in-process SDL virtual devices.
 * The second argument must be the locally compiled SDK virtual.c shim. */
#define SDL_MAIN_HANDLED
#include <SDL2/SDL.h>
#include <math.h>
#include <stdio.h>
#include <string.h>

typedef unsigned (*VirtualFn)(unsigned, unsigned);
#define REQUIRE(expr) do { if (!(expr)) { fprintf(stderr, "failed line %d\n", __LINE__); return 1; } } while (0)

int main(int argc, char **argv) {
    const char *blocked[] = {
        "SDL_JOYSTICK_HIDAPI", "SDL_JOYSTICK_RAWINPUT", "SDL_JOYSTICK_GAMEINPUT",
        "SDL_WINDOWS_GAMEINPUT", "SDL_JOYSTICK_WGI", "SDL_JOYSTICK_DIRECTINPUT",
        "SDL_DIRECTINPUT_ENABLED", "SDL_XINPUT_ENABLED", NULL
    };
    REQUIRE(argc == 2);
    SDL_SetMainReady();
    for (int i = 0; blocked[i]; ++i)
        SDL_SetHintWithPriority(blocked[i], "0", SDL_HINT_OVERRIDE);
    REQUIRE(SDL_InitSubSystem(SDL_INIT_GAMECONTROLLER) == 0);
    if (SDL_NumJoysticks() != 0) {
        fputs("Refused unexpected physical device. No test commands issued.\n", stderr);
        SDL_Quit();
        return 2;
    }
    void *module = SDL_LoadObject(argv[1]);
    REQUIRE(module);
    void *address = SDL_LoadFunction(module, "virtual_pad");
    REQUIRE(address);
    VirtualFn virtual_pad;
    _Static_assert(sizeof(address) == sizeof(virtual_pad), "unexpected function pointer size");
    memcpy(&virtual_pad, &address, sizeof(virtual_pad));
    REQUIRE(virtual_pad(0, 1) && virtual_pad(1, 1));
    SDL_GameControllerUpdate();
    SDL_LockJoysticks();
    REQUIRE(SDL_NumJoysticks() == 2);
    REQUIRE(SDL_JoystickIsVirtual(0) && SDL_JoystickIsVirtual(1));
    SDL_GameController *a = SDL_GameControllerOpen(0), *b = SDL_GameControllerOpen(1);
    SDL_UnlockJoysticks();
    REQUIRE(a && b && a != b);
    REQUIRE(SDL_GameControllerGetButton(a, SDL_CONTROLLER_BUTTON_A));
    REQUIRE(SDL_GameControllerGetButton(b, SDL_CONTROLLER_BUTTON_B));
    REQUIRE(!SDL_GameControllerGetButton(b, SDL_CONTROLLER_BUTTON_A));
    REQUIRE(SDL_GameControllerSetSensorEnabled(b, SDL_SENSOR_GYRO, SDL_TRUE) == 0);
    REQUIRE(SDL_GameControllerSetSensorEnabled(b, SDL_SENSOR_ACCEL, SDL_TRUE) == 0);
    REQUIRE(virtual_pad(1, 6) && !virtual_pad(0, 6));
    REQUIRE(virtual_pad(1, 2) && virtual_pad(1, 3));
    SDL_GameControllerUpdate();
    float spin[3], acceleration[3], x = 0, y = 0, pressure = 0;
    Uint8 down = 0;
    REQUIRE(SDL_GameControllerGetSensorData(b, SDL_SENSOR_GYRO, spin, 3) == 0);
    REQUIRE(SDL_GameControllerGetSensorData(b, SDL_SENSOR_ACCEL, acceleration, 3) == 0);
    REQUIRE(fabsf(spin[0] - 0.25f) < .001f && fabsf(acceleration[1] - 9.81f) < .001f);
    REQUIRE(SDL_GameControllerGetTouchpadFinger(b, 0, 0, &down, &x, &y, &pressure) == 0);
    REQUIRE(down && x == 0.75f && y == 0.25f && pressure == 0.625f);
    /* b is an already-opened virtual reference. Output is stored only in
     * the shim's in-memory fields, with no system device destination. */
    REQUIRE(SDL_GameControllerRumble(b, 123, 456, 5000) == 0);
    REQUIRE(SDL_GameControllerRumbleTriggers(b, 111, 222, 5000) == 0);
    REQUIRE(virtual_pad(1, 4) == ((123u << 16) | 456u));
    REQUIRE(virtual_pad(1, 5) == ((111u << 16) | 222u));
    REQUIRE(!virtual_pad(0, 4) && !virtual_pad(0, 5));
    REQUIRE(SDL_GameControllerRumble(b, 0, 0, 0) == 0);
    REQUIRE(SDL_GameControllerRumbleTriggers(b, 0, 0, 0) == 0);
    REQUIRE(!virtual_pad(1, 4) && !virtual_pad(1, 5));
    REQUIRE(virtual_pad(1, 0));
    SDL_GameControllerUpdate();
    REQUIRE(!SDL_GameControllerGetAttached(b) && SDL_GameControllerGetAttached(a));
    SDL_GameControllerClose(b);
    REQUIRE(virtual_pad(1, 1));
    SDL_GameControllerUpdate();
    REQUIRE(SDL_NumJoysticks() == 2 && SDL_JoystickIsVirtual(1));
    SDL_GameControllerClose(a);
    REQUIRE(virtual_pad(0, 0) && virtual_pad(1, 0));
    SDL_UnloadObject(module);
    SDL_Quit();
    printf("PASS SDL virtual twins, independent controls, gyro=%.3f rad/s, accel=%.3f m/s2, "
           "touch=(%.3f,%.3f,%.3f), virtual motors and triggers, release, hotplug\n",
           spin[0], acceleration[1], x, y, pressure);
    return 0;
}
