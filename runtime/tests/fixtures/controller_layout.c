/* An embedded SDK client, with two SDL virtual devices in this process.
 * The packaged command and its trusted selection logic run unchanged. */
#include "streaming.h"
#define SDL_MAIN_HANDLED
#include <SDL2/SDL.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef unsigned (*VirtualFn)(unsigned, unsigned);

static streaming_bytes bytes(const char *s) {
    return (streaming_bytes){(const uint8_t *)s, strlen(s)};
}
static void result(void *ok, streaming_bytes data) {
    if (data.len == 4 && !memcmp(data.data, "true", 4)) {
        *(int *)ok = 1;
    } else if (!(data.len == 5 && !memcmp(data.data, "false", 5))) {
        fwrite(data.data, 1, data.len, stderr);
    }
}
int main(int argc, char **argv) {
    if (argc != 2 || (strcmp(argv[1], "input-status") &&
                      strcmp(argv[1], "ui-controllers-v1") &&
                      strcmp(argv[1], "ui-controllers-set-v1") &&
                      strcmp(argv[1], "ui-controller-policy-v1"))) return 2;
    SDL_SetMainReady();
    if (SDL_InitSubSystem(SDL_INIT_GAMECONTROLLER)) return 3;
    if (SDL_NumJoysticks() != 0) {
        fputs("Controller layout test requires a dedicated SDL session\n", stderr);
        return 3;
    }
#ifdef _WIN32
    // Windows ships native SDL2. Attach process-local virtual devices only
    // after the empty-controller check above. No platform driver is needed.
    SDL_VirtualJoystickDesc desc = {0};
    desc.version = SDL_VIRTUAL_JOYSTICK_DESC_VERSION;
    desc.type = SDL_JOYSTICK_TYPE_GAMECONTROLLER;
    desc.naxes = SDL_CONTROLLER_AXIS_MAX;
    desc.nbuttons = SDL_CONTROLLER_BUTTON_MAX;
    desc.name = "SDK virtual controller";
    desc.vendor_id = 0x054c;
    desc.product_id = 0x0ce6;
    const int count = getenv("TEST_SINGLE_PAD") ? 1 : 2;
    for (int i = 0; i < count; ++i) {
        int index = SDL_JoystickAttachVirtualEx(&desc);
        if (index != i || !SDL_JoystickIsVirtual(index)) return 4;
    }
#else
    /* SDL2-compat opens SDL3 locally. Loading the virtual provider separately
     * keeps the two API versions' shared symbol names out of global scope. */
    void *module = SDL_LoadObject("./virtual.so");
    if (!module) return 4;
    void *address = SDL_LoadFunction(module, "virtual_pad");
    if (!address) return 4;
    VirtualFn virtual_pad;
    _Static_assert(sizeof(address) == sizeof(virtual_pad), "unexpected function pointer size");
    memcpy(&virtual_pad, &address, sizeof(virtual_pad));
    if (!virtual_pad(0, 1) || (!getenv("TEST_SINGLE_PAD") && !virtual_pad(1, 1))) return 4;
#endif
    streaming_endpoint *endpoint = NULL;
    const char *config = "{\"name\":\"Controller fixture\",\"id\":\"controller-fixture\",\"version\":\"1.0.0\"}";
    int ok = 0;
    if (streaming_open_v1(bytes("client"), bytes(config), NULL, &endpoint, result, &ok)) return 5;
    if (streaming_call_v1(endpoint, bytes("main"), bytes(""), result, &ok)) ok = 0;
    if (streaming_close_v1(endpoint)) ok = 0;
#ifdef _WIN32
    for (int i = count; i > 0; --i) SDL_JoystickDetachVirtual(i - 1);
#else
    virtual_pad(0, 0);
    virtual_pad(1, 0);
    SDL_UnloadObject(module);
#endif
    SDL_Quit();
    return ok ? 0 : 1;
}
