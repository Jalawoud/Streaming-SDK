#pragma once
#include <cstdint>
#ifdef _WIN32
#include <windows.h>
#else
#include <time.h>
#endif

namespace external::apis {
// Same monotonic source as the client presentation clock. The host computes
// its process-relative origin once. No IPC is needed on a timing thread.
inline uint64_t monotonic_us() {
#ifdef _WIN32
  LARGE_INTEGER ticks, frequency;
  if (!QueryPerformanceFrequency(&frequency) || !QueryPerformanceCounter(&ticks)) return 0;
  return uint64_t(ticks.QuadPart / frequency.QuadPart) * 1000000 +
         uint64_t(ticks.QuadPart % frequency.QuadPart) * 1000000 / uint64_t(frequency.QuadPart);
#else
  timespec now{};
#ifdef CLOCK_MONOTONIC_RAW
  constexpr auto clock = CLOCK_MONOTONIC_RAW;
#else
  constexpr auto clock = CLOCK_MONOTONIC;
#endif
  if (clock_gettime(clock, &now)) return 0;
  return uint64_t(now.tv_sec) * 1000000 + uint64_t(now.tv_nsec / 1000);
#endif
}
inline uint64_t sample_origin(uint64_t (*frame_clock)()) {
  const uint64_t before = monotonic_us();
  const uint64_t elapsed = frame_clock();
  const uint64_t after = monotonic_us();
  const uint64_t now = after >= before ? before + (after - before) / 2 : after;
  return now > elapsed ? now - elapsed : 0;
}
} // namespace external::apis
