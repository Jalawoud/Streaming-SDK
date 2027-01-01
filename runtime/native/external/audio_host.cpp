// Trusted end of the audio-output bridge. Only this process owns the device.
// Hardware consumes a bounded queue and never waits for plugin IPC.
#include "audio.h"
#ifdef _WIN32
#include "directsound.h"
#include "period_timer.h"
#include "wave_output.h"
#endif
#include "data_wire.h"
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
  StreamingAudioMetricsV1 latest{}; // accessed only on the submission thread
  SDL_AudioDeviceID device = 0;
  bool initialized = false, started = false;
#ifdef _WIN32
  std::unique_ptr<WaveOutput> wave;
#endif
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
#ifdef _WIN32
    // SDL2-compat backed by SDL3 omits WinMM. Retain native SDL2's
    // driver when present. Never select a device from a worker message.
    if (selected && !strcmp(selected, "winmm")) {
      bool available = false;
      for (int i = 0; i < SDL_GetNumAudioDrivers(); ++i) {
        const char *name = SDL_GetAudioDriver(i);
        if (name && !strcmp(name, selected)) available = true;
      }
      if (!available) {
        wave = std::make_unique<WaveOutput>();
        return open_device();
      }
    }
#endif
    if (SDL_AudioInit(selected) != 0) {
      std::fprintf(stderr, "[audio] SDL output initialization failed: driver=%s\n",
                   selected ? selected : "automatic");
      if (!selected || SDL_AudioInit(nullptr) != 0) return false;
    }
    initialized = true;
    return open_device();
  }

  bool open_device() {
#ifdef _WIN32
    if (wave) {
      if (!wave->open(channels, rate, frames)) return false;
      std::fprintf(stderr,
                   "[audio] sandboxed output opened: driver=winmm channels=%u rate=%u period=%u\n",
                   channels, rate, frames);
      return true;
    }
#endif
    SDL_AudioSpec spec{};
    spec.freq = int(rate);
    spec.channels = Uint8(channels);
    spec.format = AUDIO_S16SYS;
    spec.samples = Uint16(frames);
    device = SDL_OpenAudioDevice(nullptr, 0, &spec, nullptr, 0);
    if (!device) {
      std::fprintf(stderr, "[audio] SDL output open failed: driver=%s channels=%u rate=%u period=%u\n",
                   SDL_GetCurrentAudioDriver(), channels, rate, frames);
      return false;
    }
#ifdef _WIN32
    started = prime_directsound(device, channels, stop);
#else
    started = false;
#endif
    std::fprintf(stderr,
                 "[audio] sandboxed SDL output opened: driver=%s channels=%u rate=%u period=%u\n",
                 SDL_GetCurrentAudioDriver(), channels, rate, frames);
    return true;
  }

  void reconnect() {
    disconnected = true;
#ifdef _WIN32
    if (wave) wave->close();
#endif
    if (device) SDL_CloseAudioDevice(device);
    device = 0;
    std::fprintf(stderr, "[audio] default sink lost, reopening sandboxed output\n");
    while (!stop && !open_device()) {
      for (int i = 0; i < 100 && !stop; ++i) std::this_thread::sleep_for(10ms);
    }
    disconnected = false;
  }

  // SDL may drain several provider periods per device callback. Keep the
  // low-latency one-period path when the device keeps up. Otherwise ask for
  // one more period as it falls due, without blocking the hardware callback.
  void pump(Host *h) noexcept {
    try {
      const uint32_t bytes = frames * channels * sizeof(int16_t);
      using Clock = std::chrono::steady_clock;
      const auto period = std::chrono::nanoseconds(1'000'000'000ULL * frames / rate);
      // Limit extra buffering to one maximum supported device period (100 ms).
      const uint32_t limit = rate / 10 * channels * sizeof(int16_t);
      auto next = Clock::time_point::max();
      uint32_t previous = 0;
#ifdef _WIN32
      PeriodTimer timer;
#endif
      Bytes pcm;
      while (!stop) {
#ifdef _WIN32
        if (wave) {
          if (reset.exchange(false) && !wave->clear()) {
            reconnect();
            continue;
          }
          const auto state = wave->wait(timer);
          if (state == WaveOutput::State::Lost) {
            reconnect();
            continue;
          }
          if (state == WaveOutput::State::Pending || stop || reset) continue;
          pcm.clear();
          if (!call(h, audio::Render, {}, pcm, bytes) || pcm.size() != bytes) break;
          if (!stop && !reset && !wave->write(pcm)) reconnect();
          continue;
        }
#endif
        const auto status = SDL_GetAudioDeviceStatus(device);
        if (status == SDL_AUDIO_STOPPED) {
          // SDL does not revive a removed device. Drop new input while
          // reopening the system default, with no hardware handles in IPC.
          reconnect();
          next = Clock::time_point::max();
          continue;
        }
        if (reset.exchange(false)) {
          SDL_ClearQueuedAudio(device);
          next = Clock::time_point::max();
        }
        const auto queued = SDL_GetQueuedAudioSize(device);
        const auto now = Clock::now();
        // Let excess buffering drain when the device resumes or shrinks
        // its requests. Only prefetch while a full period sits untouched.
        if (queued < previous) next = now + period + 1ms;
        previous = queued;
        if (queued >= bytes &&
            (status != SDL_AUDIO_PLAYING || queued > limit - bytes || now < next)) {
          // A coarse sleep may run past the entire queued period. Keep
          // the provider's requested latency, even on a 15 ms timer tick.
#ifdef _WIN32
          if (timer.wait(std::chrono::steady_clock::now() + 1ms)) continue;
#endif
          std::this_thread::sleep_for(1ms);
          continue;
        }
        // One poll of slack avoids prefetching on ordinary timer jitter.
        // Use absolute intervals within a burst, with no catch-up after a stall.
        if (queued < bytes || now - next >= period)
          next = now + period + 1ms;
        else
          next += period;
        pcm.clear();
        if (!call(h, audio::Render, {}, pcm, bytes) || pcm.size() != bytes) break;
        if (stop || reset) continue;
        if (SDL_QueueAudio(device, pcm.data(), bytes) != 0) break;
        previous += bytes;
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
      std::fprintf(stderr, "[audio] sandboxed output stopped\n");
    }
  }
};

int32_t metrics(void *ctx, StreamingAudioMetricsV1 *sample) {
  const auto &h = *static_cast<Host *>(ctx);
  const auto &sink = *static_cast<Sink *>(h.extra);
  if (!sample || !sink.latest.sequence || !streaming_external_active(h.channel)) return 0;
  *sample = sink.latest;
  return 1;
}

int32_t deliver(void *ctx, uint32_t op, Buffer metadata, Buffer payload) {
  auto &h = *static_cast<Host *>(ctx);
  const bool measure = (h.callbacks & audio::Metrics) != 0;
  Bytes out;
  int32_t status;
  if (measure) static_cast<Sink *>(h.extra)->latest = {};
  const auto limit = sizeof(status) + (measure ? sizeof(StreamingAudioMetricsV1) : 0);
  if (!(h.audio_reports ? with_report(ctx, op, metadata, payload, out, limit) :
                          transfer(ctx, op, metadata, payload, out, limit))) return -1;
  Reader reply(out);
  if (!reply.read(status) || (status != 0 && status != 1)) return -1;
  if (reply.left()) {
    StreamingAudioMetricsV1 sample{};
    if (!measure || !reply.read(sample) || reply.left()) return -1;
    if (sample.sequence && sample.buffered_us <= 10000000 && sample.target_us <= 10000000 &&
        sample.interval_us <= 10000000 && sample.request_us <= 10000000)
      static_cast<Sink *>(h.extra)->latest = sample;
  }
  return status;
}

int32_t submit(void *ctx, const int16_t *samples, uint32_t frames) try {
  auto &sink = *static_cast<Sink *>(static_cast<Host *>(ctx)->extra);
  if (!samples || !frames || frames > sink.rate * 120 / 1000 || sink.failed) return -1;
  if (sink.disconnected) return 1;
  return deliver(ctx, audio::Submit, {}, {samples, size_t(frames) * sink.channels * sizeof(int16_t)});
} catch (...) {
  return -1;
}

int32_t position(void *ctx, uint64_t now, StreamingAudioClockV1 *clock) try {
  auto &h = *static_cast<Host *>(ctx);
  auto &sink = *static_cast<Sink *>(h.extra);
  StreamingAudioClockV1 value{};
  if (h.report.clock_ready) {
    h.report.clock_ready = false;
    if (!streaming_external_active(h.channel) || h.report.clock_received < h.report.sampled ||
        h.report.clock_received > now || h.report.clock.time_us > h.report.clock_received)
      return 0;
    value = h.report.clock;
  } else {
    Bytes out;
    if (!transfer(ctx, audio::Clock, {}, {&now, sizeof(now)}, out, sizeof(value)) ||
        out.size() != sizeof(value) || !Reader(out).read(value)) return 0;
  }
  if (value.rate != sink.rate || !value.time_us || value.time_us > now) return 0;
  *clock = value;
  return 1;
} catch (...) {
  return 0;
}
} // namespace

int32_t submit_data(void *ctx, const StreamingDataViewV1 *view) try {
  if (!ctx || !view) return -1;
  const auto &h = *static_cast<Host *>(ctx);
  if (h.contract == "audio-output/1") {
    const auto *sink = static_cast<const Sink *>(h.extra);
    if (!sink || sink->failed || !view->frame_bytes ||
        view->channels != sink->channels || view->rate != sink->rate) return -1;
    if (sink->disconnected) return 1;
  }
  Bytes in;
  return data::encode_header(in, *view)
      ? deliver(ctx, audio::Data, {in.data(), in.size()}, {view->data, view->bytes}) : -1;
} catch (...) {
  return -1;
}

bool audio_table(StreamingAudioOutputMetricsV2 &full, uint64_t callbacks) {
  auto &table = full.output;
  auto &base = table.output.base;
  const auto caps = base.capabilities & ~(STREAMING_LOCAL_FEEDBACK_SOURCE | STREAMING_AUDIO_METRICS);
  const bool measure = (base.capabilities & STREAMING_AUDIO_METRICS) != 0;
  if (measure != bool(callbacks & audio::Metrics) || (measure && !(caps & STREAMING_ROLE_V2)))
    return false;
  callbacks &= ~audio::Metrics;
  if (!caps && callbacks == audio::Samples) {
    base.size = sizeof(StreamingMediaV1);
    base.audio = submit;
  } else if (caps == STREAMING_ROLE_V2 && callbacks == (audio::Samples | audio::Position)) {
    base.size = sizeof(StreamingAudioOutputV2);
    table.output.clock = position;
    base.audio = submit;
  } else if (caps == (STREAMING_ROLE_V2 | STREAMING_DATA_VIEW) &&
             (callbacks == audio::View || callbacks == (audio::View | audio::Position))) {
    base.size = sizeof(table);
    if (callbacks & audio::Position) table.output.clock = position;
    table.submit = submit_data;
  } else {
    return false;
  }
  if (measure) {
    base.size = sizeof(full);
    full.metrics = metrics;
  }
  return true;
}

bool audio_open(Host &h, const StreamingOpenV1 &info) {
  // Data consumers may use arbitrary framing, channel counts and rates.
  // The actual playback device is available only for supported PCM modes.
  if (!info.channels || !info.rate ||
      (!(h.callbacks & audio::View) && !audio::format(info.channels, info.rate))) return false;
  auto sink = std::make_unique<Sink>(info);
  Bytes out;
  if (!call(&h, audio::Period, {}, out, sizeof(sink->frames)) ||
      out.size() != sizeof(sink->frames) || !Reader(out).read(sink->frames)) return false;
  // An output that consumes PCM without requesting an SDL device never
  // causes the host to open one.
  if (sink->frames) {
    if (!audio::format(info.channels, info.rate) || !audio::period(sink->frames, info.rate) ||
        !sink->open(info.settings)) return false;
    sink->thread = std::thread(&Sink::pump, sink.get(), &h);
  }
  h.extra = sink.release();
  return true;
}

void audio_reset(Host &h) {
  auto sink = static_cast<Sink *>(h.extra);
  if (sink) { sink->latest = {}; sink->reset = true; }
}

void audio_close(Host &h) {
  delete static_cast<Sink *>(h.extra);
  h.extra = nullptr;
}
} // namespace external
