// The viewer owns all real device handles. The worker sees SDL-compatible
// samples from this viewer only, and can route an authorized motor command.
#include "input_sdl.h"
#include <SDL.h>
#include <new>

namespace external {
namespace {
struct Device {
  SDL_GameController *pad = nullptr;
  SDL_JoystickID id = -1;
  uint32_t token = 0;
  bool motors = false, triggers = false;

  void stop(bool stop_motors, bool stop_triggers) {
    if (stop_motors && motors) {
      SDL_GameControllerRumble(pad, 0, 0, 0);
      motors = false;
    }
    if (stop_triggers && triggers) {
      SDL_GameControllerRumbleTriggers(pad, 0, 0, 0);
      triggers = false;
    }
  }
  void close() {
    if (!pad) return;
    stop(true, true);
    SDL_GameControllerClose(pad);
    *this = {};
  }
};

struct Devices {
  Device slots[16];
  uint32_t next = 1;
  bool active = false;

  void discover() {
    for (auto &dev : slots)
      if (dev.pad && !SDL_GameControllerGetAttached(dev.pad)) dev.close();
    const int count = SDL_NumJoysticks();
    for (int i = 0; i < count && next; ++i) {
      SDL_JoystickID id = SDL_JoystickGetDeviceInstanceID(i);
      if (id < 0) continue;
      Device *free = nullptr;
      for (auto &dev : slots) {
        if (dev.id == id) {
          free = nullptr;
          break;
        }
        if (!dev.pad && !free) free = &dev;
      }
      if (!free || !SDL_IsGameController(i)) continue;
      if (auto *pad = SDL_GameControllerOpen(i)) *free = {pad, id, next++};
    }
  }
};

uint16_t family(SDL_GameController *pad) {
  switch (SDL_GameControllerGetType(pad)) {
    case SDL_CONTROLLER_TYPE_XBOX360:
    case SDL_CONTROLLER_TYPE_XBOXONE: return 1;
    case SDL_CONTROLLER_TYPE_PS3:
    case SDL_CONTROLLER_TYPE_PS4:
    case SDL_CONTROLLER_TYPE_PS5: return 2;
    case SDL_CONTROLLER_TYPE_NINTENDO_SWITCH_PRO:
    case SDL_CONTROLLER_TYPE_NINTENDO_SWITCH_JOYCON_LEFT:
    case SDL_CONTROLLER_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT:
    case SDL_CONTROLLER_TYPE_NINTENDO_SWITCH_JOYCON_PAIR: return 3;
    default: break;
  }
  switch (SDL_GameControllerGetVendor(pad)) {
    case 0x045e: return 1;
    case 0x054c: return 2;
    case 0x057e: return 3;
    default: return 0;
  }
}
} // namespace

void *sdl_open() {
  auto *devices = new (std::nothrow) Devices;
  if (devices && SDL_InitSubSystem(SDL_INIT_GAMECONTROLLER) != 0) {
    delete devices;
    return nullptr;
  }
  return devices;
}

void sdl_close(void *ctx) {
  auto *devices = static_cast<Devices *>(ctx);
  if (!devices) return;
  for (auto &dev : devices->slots) dev.close();
  delete devices;
  SDL_QuitSubSystem(SDL_INIT_GAMECONTROLLER);
}

bool sdl_snapshot(void *ctx, Snapshot &state, bool allow_input) {
  state = {};
  if (!ctx) return false;
  auto &devices = *static_cast<Devices *>(ctx);
  devices.active = allow_input;
  SDL_GameControllerUpdate();
  SDL_LockJoysticks();
  devices.discover();
  static_assert(SDL_CONTROLLER_AXIS_MAX == 6 && SDL_CONTROLLER_BUTTON_MAX <= 32);
  for (unsigned i = 0; i < 16; ++i) {
    auto &dev = devices.slots[i];
    auto &out = state.pads[i];
    if (!dev.pad) continue;
    out.token = dev.token;
    out.family = family(dev.pad);
    out.rumble = (SDL_GameControllerHasRumble(dev.pad) ? 1 : 0) |
                 (SDL_GameControllerHasRumbleTriggers(dev.pad) ? 2 : 0);
    if (!allow_input) {
      dev.stop(true, true);
      continue;
    }
    for (int b = 0; b < SDL_CONTROLLER_BUTTON_MAX; ++b) {
      if (b != SDL_CONTROLLER_BUTTON_GUIDE &&
          SDL_GameControllerGetButton(dev.pad, static_cast<SDL_GameControllerButton>(b)))
        out.buttons |= 1u << b;
    }
    for (int a = 0; a < SDL_CONTROLLER_AXIS_MAX; ++a)
      out.axes[a] = SDL_GameControllerGetAxis(dev.pad, static_cast<SDL_GameControllerAxis>(a));
  }
  SDL_UnlockJoysticks();
  return true;
}

void sdl_feedback(void *ctx, const Feedback &reply, const StreamingFeedbackV1 &requested) {
  if (!ctx) return;
  auto &devices = *static_cast<Devices *>(ctx);
  const bool reset = requested.kind == STREAMING_FEEDBACK_RESET;
  const bool motors = requested.kind == STREAMING_MOTORS || requested.kind == STREAMING_LOCAL_MOTORS;
  const bool triggers = requested.kind == STREAMING_TRIGGERS;
  if (!reset && !motors && !triggers) return;

  // SDL may suppress a redundant zero command. A stop or reset must take
  // effect even when the worker supplies no feedback or has already failed.
  if (reset || !(requested.low | requested.high)) {
    for (auto &dev : devices.slots) dev.stop(reset || motors, reset || triggers);
    return;
  }
  if (!devices.active || !reply.token || reply.kind != (motors ? STREAMING_MOTORS : STREAMING_TRIGGERS) ||
      reply.low != requested.low || reply.high != requested.high) return;
  uint32_t duration = 30000;
  if (requested.kind == STREAMING_LOCAL_MOTORS) {
    if (!requested.duration_ms || requested.duration_ms > 250) return;
    duration = requested.duration_ms;
  }
  for (auto &dev : devices.slots) {
    if (dev.token != reply.token || !SDL_GameControllerGetAttached(dev.pad)) continue;
    if (motors && SDL_GameControllerHasRumble(dev.pad)) {
      SDL_GameControllerRumble(dev.pad, requested.low, requested.high, duration);
      dev.motors = true;
    }
    if (triggers && SDL_GameControllerHasRumbleTriggers(dev.pad)) {
      SDL_GameControllerRumbleTriggers(dev.pad, requested.low, requested.high, duration);
      dev.triggers = true;
    }
    break;
  }
}
} // namespace external
