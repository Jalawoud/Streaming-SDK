// In the AppContainer, providers import SDL2.dll just as in a native build.
// Forward callback audio to the worker's virtual sink. All other SDL2 calls
// are PE export forwarders to the staged copy of the packaged SDL runtime.
#include <SDL_audio.h>
#include <windows.h>
#include <cstdlib>
#include <cstring>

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

#define AUDIO_PROXY(type, name, args, call) \
  extern "C" __declspec(dllexport) type SDLCALL name args { \
    static auto fn = sink<decltype(&name)>(#name); \
    return fn call; \
  }

AUDIO_PROXY(int, SDL_AudioInit, (const char *driver), (driver))
AUDIO_PROXY(void, SDL_AudioQuit, (), ())
AUDIO_PROXY(const char *, SDL_GetCurrentAudioDriver, (), ())
AUDIO_PROXY(SDL_AudioDeviceID, SDL_OpenAudioDevice,
    (const char *device, int capture, const SDL_AudioSpec *want, SDL_AudioSpec *have, int changes),
    (device, capture, want, have, changes))
AUDIO_PROXY(void, SDL_PauseAudioDevice, (SDL_AudioDeviceID id, int pause), (id, pause))
AUDIO_PROXY(SDL_AudioStatus, SDL_GetAudioDeviceStatus, (SDL_AudioDeviceID id), (id))
AUDIO_PROXY(void, SDL_CloseAudioDevice, (SDL_AudioDeviceID id), (id))
