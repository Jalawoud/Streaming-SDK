#pragma once
#include "period_timer.h"
#include <SDL_audio.h>
#include <atomic>
#include <cstdint>
#include <cstring>
#include <thread>

namespace external {
// DirectSound can report PLAYING well before the hardware starts. Filling
// that idle queue with provider periods, then waiting for them to drain,
// creates a long gap in render callbacks. SDL can consume the first frame
// into its own buffer immediately, so wait for a second read as well.
// Return whether the device was unpaused. The normal pump handles device
// loss and queue failures even if the startup budget expires.
inline bool prime_directsound(SDL_AudioDeviceID device, uint32_t channels,
                              const std::atomic<bool> &stop) {
  const auto *name = SDL_GetCurrentAudioDriver();
  if (!name || std::strcmp(name, "directsound") || !channels || channels > 8) return false;
  using namespace std::chrono_literals;
  using Clock = std::chrono::steady_clock;
  const int16_t silence[8]{};
  const auto deadline = Clock::now() + 100ms;
  PeriodTimer timer;
  bool started = false;
  for (int i = 0; i < 2 && !stop && Clock::now() < deadline; ++i) {
    if (SDL_QueueAudio(device, silence, channels * sizeof(int16_t)) != 0) break;
    if (!started) {
      SDL_PauseAudioDevice(device, 0);
      started = true;
    }
    while (!stop && Clock::now() < deadline && SDL_GetQueuedAudioSize(device)) {
      if (SDL_GetAudioDeviceStatus(device) != SDL_AUDIO_PLAYING) return started;
      if (!timer.wait(Clock::now() + 1ms)) std::this_thread::sleep_for(1ms);
    }
  }
  return started;
}
} // namespace external
