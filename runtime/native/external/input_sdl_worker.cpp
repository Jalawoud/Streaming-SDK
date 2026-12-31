// In the isolated process, materialize the viewer's snapshots as virtual
// SDL controllers. Plugins can use their normal SDL2 polling and hotplug API.
#include "input_sdl.h"
#include <SDL.h>
#include <new>

namespace external {
namespace {
// SDL2-compat forwards these callbacks to SDL3, where success is true.
// Native SDL2 expects zero. A mismatch leaves the virtual motor idle and
// suppresses its next stop callback.
int rumble_success() {
  SDL_version version{};
  SDL_GetVersion(&version);
  return version.minor == 32 && version.patch >= 50;
}

struct VirtualPad {
  SDL_GameController *controller = nullptr;
  uint32_t token = 0;
  SDL_Joystick *joystick = nullptr;
  StreamingPadSnapshotV1 sample{};
  bool enabled[2]{};
  Feedback *pending = nullptr;

  static int SDLCALL rumble(void *ctx, uint16_t low, uint16_t high) {
    auto &pad = *static_cast<VirtualPad *>(ctx);
    *pad.pending = {pad.token, STREAMING_MOTORS, low, high};
    return rumble_success();
  }
  static int SDLCALL triggers(void *ctx, uint16_t left, uint16_t right) {
    auto &pad = *static_cast<VirtualPad *>(ctx);
    *pad.pending = {pad.token, STREAMING_TRIGGERS, left, right};
    return rumble_success();
  }

  bool attach(const PadState &state, Feedback &reply) {
    // Generic device IDs identify the family without exposing real hardware.
    static constexpr uint16_t vendors[] = {0, 0x045e, 0x054c, 0x057e};
    static constexpr uint16_t products[] = {0, 0x028e, 0x0ce6, 0x2009};
    if (state.family >= 4) return false;
    SDL_VirtualJoystickDesc desc{};
    desc.version = SDL_VIRTUAL_JOYSTICK_DESC_VERSION;
    desc.type = SDL_JOYSTICK_TYPE_GAMECONTROLLER;
    desc.naxes = SDL_CONTROLLER_AXIS_MAX;
    desc.nbuttons = SDL_CONTROLLER_BUTTON_MAX;
    desc.name = "Stream controller";
    desc.vendor_id = vendors[state.family];
    desc.product_id = products[state.family];
    desc.userdata = this;
    if (state.rumble & 1) desc.Rumble = rumble;
    if (state.rumble & 2) desc.RumbleTriggers = triggers;
    token = state.token;
    pending = &reply;
    int index = SDL_JoystickAttachVirtualEx(&desc);
    if (index < 0) return false;
    controller = SDL_GameControllerOpen(index);
    if (!controller) SDL_JoystickDetachVirtual(index);
    else joystick = SDL_GameControllerGetJoystick(controller);
    return controller != nullptr;
  }

  void detach() {
    if (controller) {
      const SDL_JoystickID id = SDL_JoystickInstanceID(SDL_GameControllerGetJoystick(controller));
      SDL_GameControllerClose(controller);
      // Device indices move after a hotplug. Match the live instance.
      for (int i = 0; i < SDL_NumJoysticks(); ++i) {
        if (SDL_JoystickGetDeviceInstanceID(i) == id) {
          SDL_JoystickDetachVirtual(i);
          break;
        }
      }
    }
    *this = {};
  }

  bool apply(const PadState &state, Feedback &reply) {
    if (token != state.token) detach();
    if (!state.token) return true;
    if (!controller && !attach(state, reply)) return false;
    if (!joystick) return false;
    for (int b = 0; b < SDL_CONTROLLER_BUTTON_MAX; ++b) {
      if (SDL_JoystickSetVirtualButton(joystick, b, (state.buttons >> b) & 1)) return false;
    }
    for (int a = 0; a < SDL_CONTROLLER_AXIS_MAX; ++a) {
      int value = state.axes[a];
      // SDL's mapped triggers are unipolar. The underlying joystick axes
      // use the full signed range with -32768 at rest.
      if (a == SDL_CONTROLLER_AXIS_TRIGGERLEFT || a == SDL_CONTROLLER_AXIS_TRIGGERRIGHT)
        value = value <= 0 ? -32768 : value * 2 - 32767;
      if (SDL_JoystickSetVirtualAxis(joystick, a, static_cast<int16_t>(value))) return false;
    }
    return true;
  }
};

struct VirtualDevices {
  VirtualPad pads[16];
  Feedback pending{};
};
// One controller activation lives on the media dispatch thread. The
// provider's other threads have no ambient access to this input snapshot.
thread_local VirtualDevices *current_mirror = nullptr;
} // namespace

void *virtual_open() {
  auto *devices = new (std::nothrow) VirtualDevices;
  if (devices && SDL_InitSubSystem(SDL_INIT_GAMECONTROLLER) != 0) {
    delete devices;
    return nullptr;
  }
  return devices;
}

void virtual_close(void *ctx) {
  auto *devices = static_cast<VirtualDevices *>(ctx);
  if (!devices) return;
  if (current_mirror == devices) current_mirror = nullptr;
  for (auto &pad : devices->pads) pad.detach();
  delete devices;
  SDL_QuitSubSystem(SDL_INIT_GAMECONTROLLER);
}

bool virtual_apply(void *ctx, const Snapshot &state, bool mirror_queries) {
  if (!ctx) return false;
  auto &devices = *static_cast<VirtualDevices *>(ctx);
  // No OS viewer event loop runs in the worker. Retire the last poll's
  // virtual joystick events before publishing the current sample.
  SDL_FlushEvents(SDL_JOYAXISMOTION, SDL_CONTROLLERSENSORUPDATE);
  current_mirror = nullptr;
  // SDL consumers cache capabilities at open. Refresh the changed
  // controller and subsequent mirrors together to keep enumeration order.
  // The real handles and their attachment tokens stay with the viewer.
  constexpr uint16_t shape = STREAMING_PAD_TOUCH | STREAMING_PAD_SECOND_TOUCH |
                             STREAMING_PAD_ACCEL | STREAMING_PAD_GYRO;
  bool refresh = false;
  for (unsigned i = 0; i < 16; ++i) {
    auto &pad = devices.pads[i];
    const auto &input = state.pads[i];
    const auto &observed = input.telemetry;
    const bool shared = mirror_queries && input.token && observed.token == input.token && observed.slot == i;
    const auto next = shared ? observed : StreamingPadSnapshotV1{};
    if (pad.controller && pad.token == input.token &&
        ((pad.sample.capabilities ^ next.capabilities) & shape)) refresh = true;
    if (refresh) pad.detach();
    if (!pad.apply(input, devices.pending)) return false;
    pad.sample = next;
  }
  if (mirror_queries) current_mirror = &devices;
  SDL_GameControllerUpdate();
  devices.pending = {};
  return true;
}

void virtual_feedback(void *ctx, Feedback &reply) {
  reply = {};
  if (!ctx) return;
  auto &devices = *static_cast<VirtualDevices *>(ctx);
  reply = devices.pending;
  devices.pending = {};
}
} // namespace external

#include "input_sdl_queries.h"
