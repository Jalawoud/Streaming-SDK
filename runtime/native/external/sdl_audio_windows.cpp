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

#define AUDIO_PROXY(type, name, args, call) \
  extern "C" type SDLCALL name args { \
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
