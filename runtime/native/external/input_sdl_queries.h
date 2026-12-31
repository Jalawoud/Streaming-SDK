// Linked into the isolated interactive media worker only. SDL2 virtual
// joysticks have no setters for touch, motion or battery. Answer the
// corresponding queries from the current approved controller snapshot.
// No OS device, hardware path, real identifier or endpoint is consulted.
#ifdef _WIN32
#define VIRTUAL_SDL extern "C"
#else
#define VIRTUAL_SDL extern "C" __attribute__((visibility("default")))
#endif

namespace {
external::VirtualPad *pad_for(SDL_GameController *handle) {
  if (handle && external::current_mirror)
    for (auto &pad : external::current_mirror->pads)
      if (pad.controller == handle && pad.token && pad.sample.token == pad.token)
        return &pad;
  return nullptr;
}

int sensor_index(SDL_SensorType type) {
  if (type == SDL_SENSOR_ACCEL) return 0;
  if (type == SDL_SENSOR_GYRO) return 1;
  return -1;
}

int surface_count(const external::VirtualPad *pad) {
  if (!pad || !(pad->sample.capabilities & STREAMING_PAD_TOUCH)) return 0;
  return pad->sample.capabilities & STREAMING_PAD_SECOND_TOUCH ? 2 : 1;
}
} // namespace

VIRTUAL_SDL int SDLCALL SDL_GameControllerGetNumTouchpads(SDL_GameController *handle) {
  return surface_count(pad_for(handle));
}
VIRTUAL_SDL int SDLCALL SDL_GameControllerGetNumTouchpadFingers(SDL_GameController *handle, int surface) {
  return surface >= 0 && surface < surface_count(pad_for(handle)) ? 2 : 0;
}
VIRTUAL_SDL int SDLCALL SDL_GameControllerGetTouchpadFinger(
    SDL_GameController *handle, int surface, int finger, Uint8 *down, float *x, float *y, float *pressure) {
  auto *pad = pad_for(handle);
  if (surface < 0 || surface >= surface_count(pad) || finger < 0 || finger >= 2) return -1;
  const auto &s = pad->sample;
  const bool pressed = (s.fingers[surface] & (1 << finger)) != 0;
  const float *contact = s.contact[surface][finger];
  if (down) *down = pressed;
  if (x) *x = pressed ? contact[0] : 0;
  if (y) *y = pressed ? contact[1] : 0;
  if (pressure) *pressure = pressed ? contact[2] : 0;
  return 0;
}

VIRTUAL_SDL SDL_bool SDLCALL SDL_GameControllerHasSensor(SDL_GameController *handle, SDL_SensorType type) {
  const auto *pad = pad_for(handle);
  const int index = sensor_index(type);
  return pad && index >= 0 && (pad->sample.capabilities & (STREAMING_PAD_ACCEL << index))
             ? SDL_TRUE : SDL_FALSE;
}
VIRTUAL_SDL int SDLCALL SDL_GameControllerSetSensorEnabled(
    SDL_GameController *handle, SDL_SensorType type, SDL_bool enabled) {
  auto *pad = pad_for(handle);
  const int index = sensor_index(type);
  if (!pad || index < 0 || !(pad->sample.capabilities & (STREAMING_PAD_ACCEL << index))) return -1;
  // This is the provider's interest in its private copy only. A request
  // here cannot enable a physical sensor or set its rate in the viewer.
  pad->enabled[index] = enabled == SDL_TRUE;
  return 0;
}
VIRTUAL_SDL SDL_bool SDLCALL SDL_GameControllerIsSensorEnabled(
    SDL_GameController *handle, SDL_SensorType type) {
  const auto *pad = pad_for(handle);
  const int index = sensor_index(type);
  return pad && index >= 0 && pad->enabled[index] ? SDL_TRUE : SDL_FALSE;
}
VIRTUAL_SDL int SDLCALL SDL_GameControllerGetSensorData(
    SDL_GameController *handle, SDL_SensorType type, float *out, int count) {
  const auto *pad = pad_for(handle);
  const int index = sensor_index(type);
  if (!pad || !out || count < 1 || index < 0 || !pad->enabled[index] ||
      !(pad->sample.motion & (1 << index))) return -1;
  // SDL requests rad/s, the controller contract carries deg/s.
  for (int i = 0; i < count && i < 3; ++i) {
    const float v = pad->sample.sensor[index][i];
    out[i] = index == 1 ? v / 57.29577951308232f : v;
  }
  return 0;
}
VIRTUAL_SDL int SDLCALL SDL_GameControllerGetSensorDataWithTimestamp(
    SDL_GameController *handle, SDL_SensorType type, Uint64 *timestamp, float *out, int count) {
  const int result = SDL_GameControllerGetSensorData(handle, type, out, count);
  if (!result && timestamp) *timestamp = 0; // no hardware timestamp in a snapshot
  return result;
}
VIRTUAL_SDL SDL_JoystickPowerLevel SDLCALL SDL_JoystickCurrentPowerLevel(SDL_Joystick *handle) {
  if (handle && external::current_mirror) {
    for (const auto &pad : external::current_mirror->pads) {
      const auto &s = pad.sample;
      if (pad.joystick != handle || !pad.token || s.token != pad.token ||
          !(s.capabilities & STREAMING_PAD_POWER)) continue;
      if (s.battery_state == 3) return SDL_JOYSTICK_POWER_WIRED;
      if (s.battery_state != 2 || s.battery_percent > 100) break;
      if (s.battery_percent <= 5) return SDL_JOYSTICK_POWER_EMPTY;
      if (s.battery_percent <= 20) return SDL_JOYSTICK_POWER_LOW;
      if (s.battery_percent <= 70) return SDL_JOYSTICK_POWER_MEDIUM;
      return SDL_JOYSTICK_POWER_FULL;
    }
  }
  return SDL_JOYSTICK_POWER_UNKNOWN;
}
#undef VIRTUAL_SDL
