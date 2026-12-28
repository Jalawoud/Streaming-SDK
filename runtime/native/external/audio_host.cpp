// Trusted end of the audio-output bridge. Only this process owns SDL. Its
// audio thread consumes a bounded queue and never waits for plugin IPC.
#include "audio.h"
#include <SDL_audio.h>
#include <SDL_thread.h>
#include <atomic>
#include <chrono>
#include <cstdio>
#include <memory>
#include <thread>

namespace external {
namespace {
using namespace std::chrono_literals;

// Do not let a request select an arbitrary SDL driver or file sink. Only
// honor a supported preference from the host's own resolved settings.
const char *driver(const StreamingSettingV1 *settings) {
  const char *value = streaming_setting(settings, "backend");
  if (!value) return nullptr;
#ifdef _WIN32
  if (!strcmp(value, "WASAPI")) return "wasapi";
  if (!strcmp(value, "DirectSound")) return "directsound";
  if (!strcmp(value, "WinMM")) return "winmm";
#else
  if (!strcmp(value, "PipeWire")) return "pipewire";
  if (!strcmp(value, "PulseAudio")) return "pulseaudio";
  if (!strcmp(value, "ALSA")) return "alsa";
#endif
  return nullptr;
}

struct Sink {
  uint32_t channels, rate;
  uint32_t frames = 0;
  SDL_AudioDeviceID device = 0;
  bool initialized = false;
  std::atomic<bool> stop{false}, failed{false}, disconnected{false}, reset{false};
  std::thread thread;

  explicit Sink(const StreamingOpenV1 &info) : channels(info.channels), rate(info.rate) {}
  ~Sink() {
    stop = true;
    if (thread.joinable()) thread.join();
    if (device) SDL_CloseAudioDevice(device);
    if (initialized) SDL_AudioQuit();
  }

  bool open(const StreamingSettingV1 *settings) {
    const char *selected = driver(settings);
    if (SDL_AudioInit(selected) != 0 && (!selected || SDL_AudioInit(nullptr) != 0))
      return false;
    initialized = true;
    return open_device();
  }

  bool open_device() {
    SDL_AudioSpec spec{};
    spec.freq = int(rate);
    spec.channels = Uint8(channels);
    spec.format = AUDIO_S16SYS;
    spec.samples = Uint16(frames);
    device = SDL_OpenAudioDevice(nullptr, 0, &spec, nullptr, 0);
    if (!device) return false;
    std::fprintf(stderr,
                 "[audio] sandboxed SDL output opened: driver=%s channels=%u rate=%u period=%u\n",
                 SDL_GetCurrentAudioDriver(), channels, rate, frames);
    return true;
  }

  // Request a new period as the driver takes the previous one. A late or
  // failed worker cannot grow the queue or block the hardware callback.
  void pump(Host *h) noexcept {
    try {
      const uint32_t bytes = frames * channels * sizeof(int16_t);
      bool started = false;
      Bytes pcm;
      while (!stop) {
        if (SDL_GetAudioDeviceStatus(device) == SDL_AUDIO_STOPPED) {
          // SDL does not revive a removed device. Drop new input while
          // reopening the system default, with no hardware handles in IPC.
          disconnected = true;
          SDL_CloseAudioDevice(device);
          device = 0;
          std::fprintf(stderr, "[audio] default sink lost, reopening sandboxed output\n");
          while (!stop && !open_device()) {
            for (int i = 0; i < 100 && !stop; ++i) std::this_thread::sleep_for(10ms);
          }
          disconnected = false;
          started = false;
          continue;
        }
        if (reset.exchange(false)) SDL_ClearQueuedAudio(device);
        if (SDL_GetQueuedAudioSize(device) >= bytes) {
          std::this_thread::sleep_for(1ms);
          continue;
        }
        pcm.clear();
        if (!call(h, audio::Render, {}, pcm, bytes) || pcm.size() != bytes ||
            SDL_QueueAudio(device, pcm.data(), bytes) != 0) break;
        if (!started) {
          SDL_PauseAudioDevice(device, 0);
          started = true;
        }
      }
    } catch (...) {
      // An allocation failure on the broker thread must not unwind into SDL.
    }
    // This pump is a C++ thread, so SDL does not clean up its thread-local storage.
    SDL_TLSCleanup();
    if (!stop) {
      failed = true;
      std::fprintf(stderr, "[audio] sandboxed SDL output stopped\n");
    }
  }
};

int32_t submit(void *ctx, const int16_t *samples, uint32_t frames) try {
  auto &sink = *static_cast<Sink *>(static_cast<Host *>(ctx)->extra);
  if (!samples || !frames || frames > sink.rate * 120 / 1000 || sink.failed) return -1;
  if (sink.disconnected) return 1;
  Bytes in, out;
  append(in, samples, size_t(frames) * sink.channels * sizeof(int16_t));
  int32_t status;
  if (!call(ctx, audio::Submit, in, out, sizeof(status)) || out.size() != sizeof(status) ||
      !Reader(out).read(status) || (status != 0 && status != 1)) return -1;
  return status;
} catch (...) {
  return -1;
}

int32_t position(void *ctx, uint64_t now, StreamingAudioClockV1 *clock) try {
  auto &sink = *static_cast<Sink *>(static_cast<Host *>(ctx)->extra);
  Bytes in, out;
  append(in, now);
  StreamingAudioClockV1 value{};
  if (!call(ctx, audio::Clock, in, out, sizeof(value)) || out.size() != sizeof(value) ||
      !Reader(out).read(value) || value.rate != sink.rate || !value.time_us ||
      value.time_us > now) return 0;
  *clock = value;
  return 1;
} catch (...) {
  return 0;
}
} // namespace

bool audio_table(StreamingAudioOutputExV2 &table, uint64_t callbacks) {
  auto &base = table.output.base;
  if (!base.capabilities && callbacks == audio::Samples) {
    base.size = sizeof(StreamingMediaV1);
  } else if (base.capabilities == STREAMING_ROLE_V2 &&
             callbacks == (audio::Samples | audio::Position)) {
    base.size = sizeof(StreamingAudioOutputV2);
    table.output.clock = position;
  } else {
    return false;
  }
  base.audio = submit;
  return true;
}

bool audio_open(Host &h, const StreamingOpenV1 &info) {
  if (!audio::format(info.channels, info.rate)) return false;
  auto sink = std::make_unique<Sink>(info);
  Bytes out;
  if (!call(&h, audio::Period, {}, out, sizeof(sink->frames)) ||
      out.size() != sizeof(sink->frames) || !Reader(out).read(sink->frames)) return false;
  // An output that consumes PCM without requesting an SDL device never
  // causes the host to open one.
  if (sink->frames) {
    if (!audio::period(sink->frames, info.rate) || !sink->open(info.settings)) return false;
    sink->thread = std::thread(&Sink::pump, sink.get(), &h);
  }
  h.extra = sink.release();
  return true;
}

void audio_reset(Host &h) {
  auto sink = static_cast<Sink *>(h.extra);
  if (sink) sink->reset = true;
}

void audio_close(Host &h) {
  delete static_cast<Sink *>(h.extra);
  h.extra = nullptr;
}
} // namespace external
