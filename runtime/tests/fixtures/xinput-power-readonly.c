/* Windows 8+ XInput 1.4, battery query only. No state, controls or device
 * identifiers are collected. No SDL-to-XInput mapping is assumed. */
#define WIN32_LEAN_AND_MEAN
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#endif
#include <windows.h>
#include <xinput.h>
#include <stdio.h>

int main(void) {
    unsigned mapped = 0, known = 0;
    for (DWORD slot = 0; slot < XUSER_MAX_COUNT; ++slot) {
        XINPUT_BATTERY_INFORMATION power = {0};
        DWORD result = XInputGetBatteryInformation(slot, BATTERY_DEVTYPE_GAMEPAD, &power);
        if (result == ERROR_DEVICE_NOT_CONNECTED) continue;
        if (result != ERROR_SUCCESS) {
            printf("XInput power query unavailable (code %lu)\n", (unsigned long)result);
            return 2;
        }
        if (power.BatteryType == BATTERY_TYPE_DISCONNECTED) continue;
        ++mapped;
        const char *state = "unknown", *level = "unknown";
        switch (power.BatteryType) {
        case BATTERY_TYPE_WIRED: state = "wired"; break;
        case BATTERY_TYPE_ALKALINE:
        case BATTERY_TYPE_NIMH:
            state = "battery";
            switch (power.BatteryLevel) {
            case BATTERY_LEVEL_EMPTY: level = "empty"; ++known; break;
            case BATTERY_LEVEL_LOW: level = "low"; ++known; break;
            case BATTERY_LEVEL_MEDIUM: level = "medium"; ++known; break;
            case BATTERY_LEVEL_FULL: level = "full"; ++known; break;
            }
            break;
        }
        printf("XInput power=%s level=%s\n", state, level);
    }
    printf("readable=%u known_levels=%u\n", mapped, known);
    return 0;
}
