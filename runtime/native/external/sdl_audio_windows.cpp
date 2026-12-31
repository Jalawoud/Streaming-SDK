// In the AppContainer, providers import SDL2.dll just as in a native build.
// Forward callback audio to the worker's virtual sink. Interactive builds
// add PE export forwarders to the staged SDL runtime. The headless build
// exports only virtual calls and a local diagnostic, with no SDL import library.
#include <SDL_audio.h>
#include <windows.h>
#include <cstdlib>
#include <cstring>

#ifdef STREAMING_AUDIO_ONLY
// Providers may import SDL_GetError even if device setup never fails.
// Keep diagnostics local. No dependency on the interactive SDL runtime.
extern "C" __declspec(dllexport) const char *SDLCALL SDL_GetError() {
  return "Virtual audio request failed";
}
#endif

namespace {
template <typename T>
T sink(const char *name) {
  const auto address = GetProcAddress(GetModuleHandleW(nullptr), name);
  if (!address) std::abort();
  T fn;
  static_assert(sizeof(fn) == sizeof(address));
  std::memcpy(&fn, &address, sizeof(fn));
  return fn;
}
} // namespace

#define WORKER_PROXY(type, name, args, call) \
  extern "C" type SDLCALL name args { \
    static auto fn = sink<decltype(&name)>(#name); \
    return fn call; \
  }

WORKER_PROXY(int, SDL_AudioInit, (const char *driver), (driver))
WORKER_PROXY(void, SDL_AudioQuit, (), ())
WORKER_PROXY(const char *, SDL_GetCurrentAudioDriver, (), ())
WORKER_PROXY(SDL_AudioDeviceID, SDL_OpenAudioDevice,
    (const char *device, int capture, const SDL_AudioSpec *want, SDL_AudioSpec *have, int changes),
    (device, capture, want, have, changes))
WORKER_PROXY(void, SDL_PauseAudioDevice, (SDL_AudioDeviceID id, int pause), (id, pause))
WORKER_PROXY(SDL_AudioStatus, SDL_GetAudioDeviceStatus, (SDL_AudioDeviceID id), (id))
WORKER_PROXY(void, SDL_CloseAudioDevice, (SDL_AudioDeviceID id), (id))

#ifndef STREAMING_AUDIO_ONLY
#include <SDL_gamecontroller.h>
WORKER_PROXY(int, SDL_GameControllerGetNumTouchpads,
    (SDL_GameController *g), (g))
WORKER_PROXY(int, SDL_GameControllerGetNumTouchpadFingers,
    (SDL_GameController *g, int surface), (g, surface))
WORKER_PROXY(int, SDL_GameControllerGetTouchpadFinger,
    (SDL_GameController *g, int surface, int finger, Uint8 *down, float *x, float *y, float *pressure), (g, surface, finger, down, x, y, pressure))
WORKER_PROXY(SDL_bool, SDL_GameControllerHasSensor,
    (SDL_GameController *g, SDL_SensorType type), (g, type))
WORKER_PROXY(int, SDL_GameControllerSetSensorEnabled,
    (SDL_GameController *g, SDL_SensorType type, SDL_bool enabled), (g, type, enabled))
WORKER_PROXY(SDL_bool, SDL_GameControllerIsSensorEnabled,
    (SDL_GameController *g, SDL_SensorType type), (g, type))
WORKER_PROXY(int, SDL_GameControllerGetSensorData,
    (SDL_GameController *g, SDL_SensorType type, float *data, int count), (g, type, data, count))
WORKER_PROXY(int, SDL_GameControllerGetSensorDataWithTimestamp,
    (SDL_GameController *g, SDL_SensorType type, Uint64 *time, float *data, int count), (g, type, time, data, count))
WORKER_PROXY(SDL_JoystickPowerLevel, SDL_JoystickCurrentPowerLevel,
    (SDL_Joystick *joy), (joy))
#endif
