// The viewer owns all real device handles. The worker sees SDL-compatible
// samples from this viewer only, and can route an authorized motor command.
#include "input_sdl.h"
#include <SDL.h>
#include <algorithm>
#include <cmath>
#include <new>
#include <utility>

extern "C" bool streaming_pad_policy_apply(const void *, SDL_GameController *const *, uint32_t, uint16_t *);
extern "C" void streaming_pad_policy_free(void *);
extern "C" void *streaming_pad_payload_hold(const void *);

namespace external {
namespace {
struct Device {
  SDL_GameController *pad = nullptr;
  SDL_JoystickID id = -1;
  uint32_t token = 0;
  bool motors = false, triggers = false;
  bool visible = true;
  bool telemetry = false;
  uint16_t rank = 0;
  bool sensor_owned[2]{};
  bool local_pulse = false;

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
    for (int sensor = 0; sensor < 2; ++sensor) {
      const auto type = sensor == 0 ? SDL_SENSOR_ACCEL : SDL_SENSOR_GYRO;
      if (sensor_owned[sensor] && SDL_GameControllerGetAttached(pad) == SDL_TRUE &&
          SDL_GameControllerIsSensorEnabled(pad, type) == SDL_TRUE)
        SDL_GameControllerSetSensorEnabled(pad, type, SDL_FALSE);
      sensor_owned[sensor] = false;
    }
    SDL_GameControllerClose(pad);
    *this = {};
  }
};

struct Devices {
  Device slots[16];
  uint32_t next = 1;
  uint64_t generation = 1;
  bool active = false;
  bool payload = false;
  void *policy = nullptr;
  bool configured = false;

  bool discover() {
    for (auto &dev : slots)
      if (dev.pad && !SDL_GameControllerGetAttached(dev.pad)) {
        dev.close();
        configured = false;
        ++generation;
      }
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
      if (auto *pad = SDL_GameControllerOpen(i)) {
        *free = {pad, id, next++};
        configured = false;
        ++generation;
      }
    }
    if (!policy || configured) return true;
    // Recover stable enumeration order before disambiguating identical
    // devices. Tokens are issued by the viewer, never by the provider.
    std::sort(slots, slots + 16, [](const Device &a, const Device &b) { return a.token < b.token; });
    SDL_GameController *handles[16]{};
    uint16_t order[16]{};
    uint32_t n = 0;
    for (auto &dev : slots)
      if (dev.pad) handles[n++] = dev.pad;
    payload = false;
    if (!streaming_pad_policy_apply(policy, handles, n, order)) return false;
    uint32_t i = 0;
    bool visible = false, all_approved = true;
    for (auto &dev : slots) {
      if (!dev.pad) continue;
      const auto route = order[i++];
      dev.rank = route & 0x3fff;
      if (dev.rank >= n) return false;
      dev.visible = (route & 0x4000) != 0;
      dev.telemetry = dev.visible && route != UINT16_MAX && (route & 0x8000) == 0x8000;
      if (dev.visible) {
        visible = true;
        all_approved &= (route & 0x8000) != 0;
      } else {
        dev.stop(true, true);
      }
    }
    std::sort(slots, slots + 16, [](const Device &a, const Device &b) {
      if (!!a.pad != !!b.pad) return a.pad != nullptr;
      if (a.visible != b.visible) return a.visible;
      return a.rank < b.rank;
    });
    // Legacy providers can reorder their own array. Only expose opaque
    // feedback payloads when every possible destination was approved.
    payload = visible && all_approved;
    configured = true;
    return true;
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

void sdl_policy(void *ctx, void *policy) {
  auto &devices = *static_cast<Devices *>(ctx);
  streaming_pad_policy_free(devices.policy);
  devices.policy = policy;
  devices.configured = false;
  ++devices.generation;
}

void sdl_close(void *ctx) {
  auto *devices = static_cast<Devices *>(ctx);
  if (!devices) return;
  for (auto &dev : devices->slots) dev.close();
  streaming_pad_policy_free(devices->policy);
  delete devices;
  SDL_QuitSubSystem(SDL_INIT_GAMECONTROLLER);
}

bool sdl_snapshot(void *ctx, Snapshot &state, bool allow_input, bool allow_telemetry,
                  DeviceReview *review, bool focused, uint8_t features) {
  state = {};
  if (!ctx) return false;
  auto &devices = *static_cast<Devices *>(ctx);
  const auto identify = review ? std::exchange(review->identify, 0) : 0;
  const auto share = review ? std::exchange(review->share, 0) : 0;
  devices.active = allow_input;
  SDL_GameControllerUpdate();
  SDL_LockJoysticks();
  if (!devices.discover()) {
    SDL_UnlockJoysticks();
    return false;
  }
  state.generation = devices.generation;
  static_assert(SDL_CONTROLLER_AXIS_MAX == 6 && SDL_CONTROLLER_BUTTON_MAX <= 32);
  for (unsigned i = 0; i < 16; ++i) {
    auto &dev = devices.slots[i];
    auto &out = state.pads[i];
    if (review && (!dev.pad || !dev.visible)) review->rows[i] = {};
    if (!dev.pad) continue;
    const bool selected = allow_input && focused && review && dev.visible &&
                          review->tokens[i] == dev.token;
    // A temporary selection never substitutes for a failed saved-profile
    // lease. Opaque feedback payloads still require all saved approvals.
    const bool approved = dev.visible && features &&
                          (dev.telemetry ? allow_telemetry : selected && (share & (1u << i)));
    const bool sensor_access = approved && (features & Sensors);
    for (int sensor = 0; sensor < 2; ++sensor) {
      const auto type = sensor == 0 ? SDL_SENSOR_ACCEL : SDL_SENSOR_GYRO;
      if (SDL_GameControllerHasSensor(dev.pad, type) != SDL_TRUE) continue;
      const bool enabled = SDL_GameControllerIsSensorEnabled(dev.pad, type) == SDL_TRUE;
      if (sensor_access && !enabled) {
        dev.sensor_owned[sensor] = SDL_GameControllerSetSensorEnabled(dev.pad, type, SDL_TRUE) == 0;
      } else if (!sensor_access && dev.sensor_owned[sensor] && enabled) {
        if (SDL_GameControllerSetSensorEnabled(dev.pad, type, SDL_FALSE) == 0)
          dev.sensor_owned[sensor] = false;
      }
    }
    if (!dev.visible) continue;
    out.token = dev.token;
    out.family = family(dev.pad);
    out.rumble = (SDL_GameControllerHasRumble(dev.pad) ? 1 : 0) |
                 (SDL_GameControllerHasRumbleTriggers(dev.pad) ? 2 : 0);
    if (review) {
      auto &row = review->rows[i];
      if (row.token != dev.token) {
        row = {};
        row.token = dev.token;
        row.percent = 255;
        if (const char *name = SDL_GameControllerName(dev.pad))
          SDL_strlcpy(row.name, name, sizeof(row.name));
      }
      row.rumble = out.rumble & 1;
      row.saved = dev.telemetry && features;
      // A local identification pulse cannot replace a game's rumble.
      if (selected && (identify & (1u << i)) && row.rumble && (!dev.motors || dev.local_pulse) &&
          SDL_GameControllerRumble(dev.pad, 12000, 18000, 180) == 0)
        dev.motors = dev.local_pulse = true;
    }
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
    if (!approved && !review) continue;
    SDL_Joystick *joystick = SDL_GameControllerGetJoystick(dev.pad);
    const auto power = SDL_JoystickCurrentPowerLevel(joystick);
    const bool known = power >= SDL_JOYSTICK_POWER_EMPTY && power <= SDL_JOYSTICK_POWER_WIRED;
    const uint8_t status = !known ? 0 : power == SDL_JOYSTICK_POWER_WIRED ? 3 : 2;
    const uint8_t percent = power == SDL_JOYSTICK_POWER_EMPTY ? 5 :
                            power == SDL_JOYSTICK_POWER_LOW ? 20 :
                            power == SDL_JOYSTICK_POWER_MEDIUM ? 50 :
                            power == SDL_JOYSTICK_POWER_FULL ? 90 : 255;
    if (review) {
      review->rows[i].power = status;
      review->rows[i].percent = percent;
    }
    if (!approved) continue;
    auto &telemetry = out.telemetry;
    telemetry.token = dev.token;
    telemetry.slot = static_cast<uint8_t>(i);
    telemetry.family = static_cast<uint8_t>(out.family);
    if (SDL_GameControllerHasRumble(dev.pad)) telemetry.capabilities |= STREAMING_PAD_MOTORS;
    if (SDL_GameControllerHasRumbleTriggers(dev.pad)) telemetry.capabilities |= STREAMING_PAD_TRIGGERS;
    if (known && (features & Power)) {
      telemetry.capabilities |= STREAMING_PAD_POWER;
      telemetry.battery_state = status;
      telemetry.battery_percent = percent;
    }
    if (!sensor_access) continue;
    for (int sensor = 0; sensor < 2; ++sensor) {
      const auto type = sensor == 0 ? SDL_SENSOR_ACCEL : SDL_SENSOR_GYRO;
      if (SDL_GameControllerHasSensor(dev.pad, type) != SDL_TRUE) continue;
      telemetry.capabilities |= sensor == 0 ? STREAMING_PAD_ACCEL : STREAMING_PAD_GYRO;
      if (SDL_GameControllerIsSensorEnabled(dev.pad, type) != SDL_TRUE) continue;
      float values[3]{};
      if (SDL_GameControllerGetSensorData(dev.pad, type, values, 3) == 0) {
        if (std::all_of(values, values + 3, [](float value) { return std::isfinite(value); })) {
          telemetry.motion |= static_cast<uint8_t>(1u << sensor);
          std::copy(values, values + 3, telemetry.sensor[sensor]);
          if (sensor == 1)
            for (float &value : telemetry.sensor[sensor]) value *= 57.29577951308232f;
        }
      }
    }
    const int surfaces = SDL_GameControllerGetNumTouchpads(dev.pad);
    if (surfaces > 0) telemetry.capabilities |= STREAMING_PAD_TOUCH;
    if (surfaces > 1) telemetry.capabilities |= STREAMING_PAD_SECOND_TOUCH;
    for (int surface = 0; surface < std::min(surfaces, 2); ++surface) {
      const int fingers = SDL_GameControllerGetNumTouchpadFingers(dev.pad, surface);
      for (int finger = 0; finger < std::min(fingers, 2); ++finger) {
        Uint8 down = 0;
        float x = 0, y = 0, pressure = 0;
        if (SDL_GameControllerGetTouchpadFinger(dev.pad, surface, finger, &down, &x, &y, &pressure) == 0 &&
            down && std::isfinite(x) && std::isfinite(y) && std::isfinite(pressure) &&
            x >= 0.0f && x <= 1.0f && y >= 0.0f && y <= 1.0f &&
            pressure >= 0.0f && pressure <= 1.0f) {
          telemetry.fingers[surface] |= static_cast<uint8_t>(1u << finger);
          telemetry.contact[surface][finger][0] = x;
          telemetry.contact[surface][finger][1] = y;
          telemetry.contact[surface][finger][2] = pressure;
        }
      }
    }
  }
  SDL_UnlockJoysticks();
  return true;
}

void *sdl_payload_hold(void *ctx) {
  auto *devices = static_cast<Devices *>(ctx);
  if (!devices || !devices->active || !devices->payload || !devices->policy) return nullptr;
  for (const auto &dev : devices->slots)
    if (dev.pad && dev.visible && !SDL_GameControllerGetAttached(dev.pad)) return nullptr;
  return streaming_pad_payload_hold(devices->policy);
}

void *sdl_telemetry_hold(void *ctx) {
  auto *devices = static_cast<Devices *>(ctx);
  if (!devices || !devices->policy) return nullptr;
  // The caller holds this revision guard through the synchronous worker call.
  // Unlike payloads, telemetry is authorized independently per visible pad.
  return streaming_pad_payload_hold(devices->policy);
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
    if (dev.token != reply.token || !dev.visible || !SDL_GameControllerGetAttached(dev.pad)) continue;
    if (motors && SDL_GameControllerHasRumble(dev.pad)) {
      SDL_GameControllerRumble(dev.pad, requested.low, requested.high, duration);
      dev.motors = true;
      dev.local_pulse = requested.kind == STREAMING_LOCAL_MOTORS;
    }
    if (triggers && SDL_GameControllerHasRumbleTriggers(dev.pad)) {
      SDL_GameControllerRumbleTriggers(dev.pad, requested.low, requested.high, duration);
      dev.triggers = true;
    }
    break;
  }
}
} // namespace external
