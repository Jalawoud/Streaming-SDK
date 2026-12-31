#pragma once
#include <windows.h>
#include <chrono>

namespace external {
// A scheduler tick can exceed an audio period or a 120 Hz interval.
// Keep this timer private to the owner thread. No global timer changes.
class PeriodTimer {
  using Clock = std::chrono::steady_clock;
  HANDLE timer = nullptr;
 public:
  PeriodTimer() = default;
  PeriodTimer(const PeriodTimer &) = delete;
  PeriodTimer &operator=(const PeriodTimer &) = delete;
  ~PeriodTimer() { if (timer) CloseHandle(timer); }
  bool wait(Clock::time_point deadline) {
    if (!timer) {
      constexpr DWORD highResolution = 0x00000002;
      timer = CreateWaitableTimerExW(nullptr, nullptr, highResolution, SYNCHRONIZE | TIMER_MODIFY_STATE);
      if (!timer) return false;
    }
    for (;;) {
      auto ns = std::chrono::duration_cast<std::chrono::nanoseconds>(deadline - Clock::now()).count();
      if (ns <= 0) return true;
      LARGE_INTEGER delay{};
      delay.QuadPart = -((ns + 99) / 100);
      if (!SetWaitableTimer(timer, &delay, 0, nullptr, nullptr, FALSE) ||
          WaitForSingleObject(timer, 2000) != WAIT_OBJECT_0) return false;
    }
  }
};
} // namespace external
