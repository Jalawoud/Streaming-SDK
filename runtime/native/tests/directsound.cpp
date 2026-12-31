// Windows, no device needed. Build with the SDL2 include path and no SDL DLL.
// cl /std:c++17 /EHsc /DNOMINMAX /I...\SDL2 native\tests\directsound.cpp
#include "../external/directsound.h"
#include <cassert>

static std::atomic<bool> stop{false};
static const char *driver = "directsound";
static unsigned queued, plays, reads, channels;
enum class Mode { Cold, Stopped, Cancel, QueueFailed, Stalled };
static Mode mode;

extern "C" const char *SDLCALL SDL_GetCurrentAudioDriver() { return driver; }

extern "C" int SDLCALL SDL_QueueAudio(SDL_AudioDeviceID device, const void *data, Uint32 size) {
  assert(device == 1 && size == channels * sizeof(int16_t));
  for (unsigned i = 0; i < channels; ++i) assert(!static_cast<const int16_t *>(data)[i]);
  assert(queued == 0 || reads >= 1);
  ++queued;
  return mode == Mode::QueueFailed ? -1 : 0;
}

extern "C" void SDLCALL SDL_PauseAudioDevice(SDL_AudioDeviceID device, int pause) {
  assert(device == 1 && queued == 1 && !pause);
  ++plays;
}

extern "C" Uint32 SDLCALL SDL_GetQueuedAudioSize(SDL_AudioDeviceID device) {
  assert(device == 1 && plays == 1);
  ++reads;
  if (mode == Mode::Cold) {
    // SDL takes the first frame immediately. The device wakes up later.
    if (queued == 1 || reads >= 5) return 0;
  }
  if (mode == Mode::Cancel) stop = true;
  return channels * sizeof(int16_t);
}

extern "C" SDL_AudioStatus SDLCALL SDL_GetAudioDeviceStatus(SDL_AudioDeviceID device) {
  assert(device == 1);
  return mode == Mode::Stopped ? SDL_AUDIO_STOPPED : SDL_AUDIO_PLAYING;
}

int main() {
  const auto start = [](unsigned count, Mode test = Mode::Cold) {
    queued = plays = reads = 0;
    mode = test;
    channels = count;
    return external::prime_directsound(1, channels, stop);
  };
  for (unsigned count = 1; count <= 8; ++count) {
    assert(start(count));
    assert(queued == 2 && reads == 5 && plays == 1);
  }
  assert(!start(0) && !queued);
  assert(!start(9) && !queued);
  assert(!start(2, Mode::QueueFailed) && queued == 1 && !plays);
  assert(start(2, Mode::Stopped) && queued == 1 && reads == 1);
  assert(start(2, Mode::Cancel) && queued == 1 && reads == 1);
  assert(!start(2) && !queued);
  stop = false;
  const auto begin = std::chrono::steady_clock::now();
  assert(start(2, Mode::Stalled) && queued == 1 && plays == 1 && reads);
  const auto elapsed = std::chrono::steady_clock::now() - begin;
  assert(elapsed >= std::chrono::milliseconds(100) && elapsed < std::chrono::seconds(2));
  driver = "wasapi";
  assert(!start(2) && !queued);
  driver = nullptr;
  assert(!start(2) && !queued);
}
