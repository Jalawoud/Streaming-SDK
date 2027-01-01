#pragma once

// The Windows SDL2 compatibility library can omit the WinMM driver. Keep
// explicit WinMM playback in the trusted process, behind the same PCM ABI.
#include "audio.h"
#include <windows.h>
#include <mmsystem.h>
#include <mmreg.h>
#include <algorithm>
#include <chrono>
#include <cstdio>

namespace external {
// waveOut can release several buffers together. Once primed, use the
// stream period to spread refills out. The device always owns the upper
// bound and every outstanding buffer, even across a timer failure.
class WaveCadence {
  using Clock = std::chrono::steady_clock;
  static constexpr unsigned slack = 2;
  Clock::duration period{};
  Clock::time_point next{};
  unsigned prime = 0, remaining = 0;
  bool paced = false;

 public:
  unsigned configure(uint32_t channels, uint32_t rate, uint32_t frames) {
    *this = {};
    if (!audio::format(channels, rate) || !audio::period(frames, rate)) return 0;
    // Prime the playing buffer plus 40 ms rounded up to whole periods.
    // Reserve two more headers only for short periods. This keeps the
    // queue within 100 ms beyond the playing buffer for every format.
    prime = 1 + (rate / 25 + frames - 1) / frames;
    paced = frames <= rate / 50;
    period = std::chrono::nanoseconds(1'000'000'000ULL * frames / rate);
    reset();
    return capacity();
  }

  unsigned capacity() const { return prime + (paced ? slack : 0); }
  void reset() {
    remaining = prime;
    next = {};
  }

  template<class Timer>
  bool defer(unsigned queued, Clock::time_point now, Timer &timer) {
    // Restore a depleted queue immediately. During normal playback let
    // the ring move by up to two periods either side of the prime depth.
    if (!paced || remaining || queued + slack < prime || now >= next) return false;
    if (!timer.wait((std::min)(next, now + std::chrono::milliseconds(10)))) {
      // Recheck the original queue bound before requesting any more PCM.
      paced = false;
    }
    return true;
  }

  void submitted(Clock::time_point now) {
    if (!paced) return;
    if (remaining) {
      // Let 15 ms of the initial 40 ms reserve drain before steady
      // playback. Count from the last write, after worker startup.
      if (--remaining == 0) next = now + period + std::chrono::milliseconds(15);
    } else if (now >= next + 2 * period || now + std::chrono::milliseconds(2) < next) {
      // A stall or an early emergency refill starts a new cadence.
      next = now + period;
    } else {
      next += period;
    }
  }
};

class WaveOutput {
  using Clock = std::chrono::steady_clock;
  // Each header points only to stable, broker-owned storage until reset
  // and unprepare complete. Allocate the whole ring before preparing it.
  struct Slot {
    WAVEHDR header{};
    Bytes data;
  };
  std::vector<Slot> slots;
  unsigned cursor = 0;
  HANDLE ready = nullptr;
  HWAVEOUT device = nullptr;
  Clock::time_point deadline{};
  WaveCadence cadence;

 public:
  WaveOutput() = default;
  WaveOutput(const WaveOutput &) = delete;
  WaveOutput &operator=(const WaveOutput &) = delete;
  ~WaveOutput() { close(); }

  bool open(uint32_t channels, uint32_t rate, uint32_t frames) {
    if (ready) return false;
    const auto count = cadence.configure(channels, rate, frames);
    if (!count) return false;
    slots.resize(count);
    WAVEFORMATEXTENSIBLE spec{};
    auto &fmt = spec.Format;
    fmt.wFormatTag = WAVE_FORMAT_PCM;
    fmt.nChannels = WORD(channels);
    fmt.nSamplesPerSec = rate;
    fmt.wBitsPerSample = 16;
    fmt.nBlockAlign = WORD(channels * sizeof(int16_t));
    fmt.nAvgBytesPerSec = rate * fmt.nBlockAlign;
    if (channels > 2) {
      // SDL channel order, with the client's back pair for 5.1.
      constexpr DWORD mask[] = {0, 4, 3, 0xb, 0x33, 0x3b, 0x3f, 0x70f, 0x63f};
      fmt.wFormatTag = WAVE_FORMAT_EXTENSIBLE;
      fmt.cbSize = sizeof(spec) - sizeof(fmt);
      spec.Samples.wValidBitsPerSample = fmt.wBitsPerSample;
      spec.dwChannelMask = mask[channels];
      spec.SubFormat = {WAVE_FORMAT_PCM, 0, 0x10, {0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71}};
    }
    ready = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!ready) return false;
    HWAVEOUT opened = nullptr;
    auto status = waveOutOpen(&opened, WAVE_MAPPER, &fmt,
                              reinterpret_cast<DWORD_PTR>(ready), 0, CALLBACK_EVENT);
    if (status != MMSYSERR_NOERROR) {
      std::fprintf(stderr, "[audio] WinMM output open failed (%u)\n", unsigned(status));
      close();
      return false;
    }
    device = opened;
    for (auto &s : slots) {
      s.data.resize(frames * fmt.nBlockAlign);
      s.header.lpData = reinterpret_cast<LPSTR>(s.data.data());
      s.header.dwBufferLength = DWORD(s.data.size());
      if (waveOutPrepareHeader(device, &s.header, sizeof(s.header)) != MMSYSERR_NOERROR) {
        close();
        return false;
      }
    }
    return true;
  }

  bool clear() {
    if (!device || waveOutReset(device) != MMSYSERR_NOERROR) return false;
    cursor = 0;
    cadence.reset();
    return true;
  }
  void close() {
    if (device) {
      waveOutReset(device);
      for (auto &s : slots) {
        if (s.header.dwFlags & WHDR_PREPARED)
          waveOutUnprepareHeader(device, &s.header, sizeof(s.header));
        s.header = {};
      }
      waveOutClose(device);
      device = nullptr;
    }
    if (ready) CloseHandle(ready);
    ready = nullptr;
    cursor = 0;
    slots.clear();
  }

  enum class State { Available, Pending, Lost };
  template<class Timer>
  State wait(Timer &timer) {
    if (!device) return State::Lost;
    const auto queued = unsigned(std::count_if(slots.begin(), slots.end(), [](const Slot &s) {
      return (s.header.dwFlags & WHDR_INQUEUE) != 0;
    }));
    if (queued >= cadence.capacity() || (slots[cursor].header.dwFlags & WHDR_INQUEUE)) {
      // Stay responsive to reset and close if the device stops draining.
      if (WaitForSingleObject(ready, 10) == WAIT_FAILED) return State::Lost;
      return Clock::now() < deadline ? State::Pending : State::Lost;
    }
    return cadence.defer(queued, Clock::now(), timer) ? State::Pending : State::Available;
  }
  bool write(const Bytes &pcm) {
    if (!device) return false;
    auto &s = slots[cursor];
    if (pcm.size() != s.data.size() || (s.header.dwFlags & WHDR_INQUEUE)) return false;
    std::memcpy(s.data.data(), pcm.data(), pcm.size());
    if (waveOutWrite(device, &s.header, sizeof(s.header)) != MMSYSERR_NOERROR) return false;
    if (++cursor == slots.size()) cursor = 0;
    const auto now = Clock::now();
    cadence.submitted(now);
    deadline = now + std::chrono::seconds(1);
    return true;
  }
};
} // namespace external
