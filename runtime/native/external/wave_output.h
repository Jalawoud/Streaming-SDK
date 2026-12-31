#pragma once

// The Windows SDL2 compatibility library can omit the WinMM driver. Keep
// explicit WinMM playback in the trusted process, behind the same PCM ABI.
#include "audio.h"
#include <windows.h>
#include <mmsystem.h>
#include <mmreg.h>
#include <chrono>
#include <cstdio>

namespace external {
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

 public:
  WaveOutput() = default;
  WaveOutput(const WaveOutput &) = delete;
  WaveOutput &operator=(const WaveOutput &) = delete;
  ~WaveOutput() { close(); }

  static uint32_t capacity(uint32_t channels, uint32_t rate, uint32_t frames) {
    if (!audio::format(channels, rate) || !audio::period(frames, rate)) return 0;
    // waveOut may return several headers at once after 30-40 ms. Cover
    // that interval in whole callback periods plus the playing period.
    // 2..17 headers, with at most 100 ms queued beyond the one playing.
    return 1 + (rate / 25 + frames - 1) / frames;
  }

  bool open(uint32_t channels, uint32_t rate, uint32_t frames) {
    const auto count = capacity(channels, rate, frames);
    if (ready || !count) return false;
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
  State wait() {
    if (!device) return State::Lost;
    auto &header = slots[cursor].header;
    if (!(header.dwFlags & WHDR_INQUEUE)) return State::Available;
    // Stay responsive to a reset or close even if a device disappears.
    if (WaitForSingleObject(ready, 10) == WAIT_FAILED) return State::Lost;
    if (!(header.dwFlags & WHDR_INQUEUE)) return State::Available;
    return Clock::now() < deadline ? State::Pending : State::Lost;
  }
  bool write(const Bytes &pcm) {
    auto &s = slots[cursor];
    if (!device || pcm.size() != s.data.size() || (s.header.dwFlags & WHDR_INQUEUE)) return false;
    std::memcpy(s.data.data(), pcm.data(), pcm.size());
    if (waveOutWrite(device, &s.header, sizeof(s.header)) != MMSYSERR_NOERROR) return false;
    if (++cursor == slots.size()) cursor = 0;
    deadline = Clock::now() + std::chrono::seconds(1);
    return true;
  }
};
} // namespace external
