// A compatibility device for SDL2 callback sinks. These entry points live
// only in the isolated helper. They grant no device or socket access. The
// trusted sink controls when and how many samples the worker can return.
#include "audio.h"
#include "data_wire.h"
#include <SDL_audio.h>
#include <algorithm>
#include <cmath>
#include <memory>

namespace {
struct Output {
  uint32_t channels, rate;
  SDL_AudioSpec spec{};
  SDL_AudioStatus status = SDL_AUDIO_STOPPED;
};

// SDL may be used by unrelated roles in the same library. Only a call on an
// open audio instance may request its own virtual device.
thread_local Output *current;
struct Scope {
  Output *previous = current;
  explicit Scope(Output *output) { current = output; }
  ~Scope() { current = previous; }
};
constexpr SDL_AudioDeviceID Device = 2;
} // namespace

#ifdef _WIN32
// The headless helper also serves the seven virtual audio functions.
// It imports no SDL runtime and never opens the real playback device.
#define AUDIO_EXPORT extern "C"
#else
#define AUDIO_EXPORT extern "C" __attribute__((visibility("default")))
#endif

AUDIO_EXPORT int SDLCALL SDL_AudioInit(const char *) { return current ? 0 : -1; }
AUDIO_EXPORT void SDLCALL SDL_AudioQuit() { SDL_CloseAudioDevice(Device); }
AUDIO_EXPORT const char *SDLCALL SDL_GetCurrentAudioDriver() {
  return current ? "streaming-broker" : nullptr;
}
AUDIO_EXPORT SDL_AudioDeviceID SDLCALL SDL_OpenAudioDevice(
    const char *name, int capture, const SDL_AudioSpec *want, SDL_AudioSpec *have, int) {
  if (!current || !external::audio::format(current->channels, current->rate) ||
      name || capture || !want || !want->callback || current->spec.callback ||
      want->freq != int(current->rate) || want->channels != current->channels ||
      (want->format != AUDIO_F32SYS && want->format != AUDIO_S16SYS) ||
      !external::audio::period(want->samples, current->rate)) return 0;
  auto &spec = current->spec;
  spec = *want;
  spec.silence = 0;
  spec.size = uint32_t(spec.samples) * spec.channels * (SDL_AUDIO_BITSIZE(spec.format) / 8);
  if (have) *have = spec;
  current->status = SDL_AUDIO_PAUSED;
  return Device;
}
AUDIO_EXPORT void SDLCALL SDL_PauseAudioDevice(SDL_AudioDeviceID id, int pause) {
  if (current && id == Device && current->spec.callback)
    current->status = pause ? SDL_AUDIO_PAUSED : SDL_AUDIO_PLAYING;
}
AUDIO_EXPORT SDL_AudioStatus SDLCALL SDL_GetAudioDeviceStatus(SDL_AudioDeviceID id) {
  return current && id == Device ? current->status : SDL_AUDIO_STOPPED;
}
AUDIO_EXPORT void SDLCALL SDL_CloseAudioDevice(SDL_AudioDeviceID id) {
  if (current && id == Device) {
    current->spec = {};
    current->status = SDL_AUDIO_STOPPED;
  }
}

namespace external {
uint64_t audio_callbacks(const StreamingMediaV1 *api) {
  const auto caps = api->capabilities & ~(STREAMING_LOCAL_FEEDBACK_SOURCE | STREAMING_AUDIO_METRICS);
  uint64_t extra = 0;
  if (api->capabilities & STREAMING_AUDIO_METRICS) {
    if (!(caps & STREAMING_ROLE_V2) || api->size < sizeof(StreamingAudioOutputMetricsV2)) return 0;
    const auto &t = *reinterpret_cast<const StreamingAudioOutputMetricsV2 *>(api);
    if (!t.metrics || (!(caps & STREAMING_DATA_VIEW) && t.output.submit)) return 0;
    extra = audio::Metrics;
  }
  if (!api->reset) return 0;
  if (caps == (STREAMING_ROLE_V2 | STREAMING_DATA_VIEW)) {
    if (api->size < sizeof(StreamingAudioOutputExV2)) return 0;
    const auto &table = *reinterpret_cast<const StreamingAudioOutputExV2 *>(api);
    if (!table.submit) return 0;
    return extra | audio::View | (table.output.clock ? uint64_t(audio::Position) : 0);
  }
  if (!api->audio) return 0;
  if (!caps) return audio::Samples;
  if (caps != STREAMING_ROLE_V2 || api->size < sizeof(StreamingAudioOutputV2) ||
      !reinterpret_cast<const StreamingAudioOutputV2 *>(api)->clock) return 0;
  return extra | audio::Samples | audio::Position;
}

bool audio_open(Worker &w, StreamingOpenV1 &info) {
  const auto mask = audio_callbacks(w.api);
  if (!mask || !info.channels || !info.rate ||
      (!(mask & audio::View) && !audio::format(info.channels, info.rate))) return false;
  std::unique_ptr<Output> output(new Output{info.channels, info.rate});
  Scope scope(output.get());
  w.context = w.api->open(&info);
  if (!w.context) return false;
  w.extra = output.release();
  return true;
}

void audio_close(Worker &w) {
  std::unique_ptr<Output> output(static_cast<Output *>(w.extra));
  Scope scope(output.get());
  if (w.context) w.api->close(w.context);
  w.context = w.extra = nullptr;
}

bool audio_reset(Worker &w) {
  Scope scope(static_cast<Output *>(w.extra));
  w.api->reset(w.context);
  return true;
}

// One optional reading travels with the submit result. Never poll from
// the hardware callback, and never use a zero sample for missing data.
static void submitted(Worker &w, Bytes &out, int32_t result) {
  append(out, result);
  if ((w.api->capabilities & STREAMING_AUDIO_METRICS) && (result == 0 || result == 1)) {
    StreamingAudioMetricsV1 sample{};
    auto f = reinterpret_cast<const StreamingAudioOutputMetricsV2 *>(w.api)->metrics;
    if (f(w.context, &sample) == 1) append(out, sample);
  }
}

bool audio_call(Worker &w, uint32_t op, Reader &in, Bytes &out) {
  Scope scope(static_cast<Output *>(w.extra));
  if (!current || !w.context) return false;
  const auto spec = current->spec;
  if (op == audio::Period && !in.left()) {
    append(out, uint32_t(spec.samples));
    return true;
  }
  if (op == audio::Data && (audio_callbacks(w.api) & audio::View)) {
    data::View value;
    if (!value.decode(in) || value.view.channels != current->channels ||
        value.view.rate != current->rate || !value.view.frame_bytes) return false;
    const auto &table = *reinterpret_cast<const StreamingAudioOutputExV2 *>(w.api);
    submitted(w, out, table.submit(w.context, &value.view));
    return true;
  }
  if (op == audio::Submit && (audio_callbacks(w.api) & audio::Samples)) {
    const auto stride = current->channels * sizeof(int16_t);
    if (!in.left() || in.left() % stride || in.left() / stride > current->rate * 120 / 1000)
      return false;
    std::vector<int16_t> pcm(in.left() / sizeof(int16_t));
    if (!in.read(pcm.data(), in.left())) return false;
    submitted(w, out, w.api->audio(w.context, pcm.data(), uint32_t(pcm.size() / current->channels)));
    return true;
  }
  if (op == audio::Render && !in.left() && spec.callback) {
    const size_t count = size_t(spec.samples) * spec.channels;
    std::vector<int16_t> pcm(count);
    if (current->status == SDL_AUDIO_PLAYING) {
      if (spec.format == AUDIO_F32SYS) {
        std::vector<float> samples(count);
        spec.callback(spec.userdata, reinterpret_cast<Uint8 *>(samples.data()), int(spec.size));
        for (size_t i = 0; i < count; ++i) {
          const float s = samples[i];
          if (std::isfinite(s))
            pcm[i] = int16_t(std::clamp(s * 32768.f, -32768.f, 32767.f));
        }
      } else {
        spec.callback(spec.userdata, reinterpret_cast<Uint8 *>(pcm.data()), int(spec.size));
      }
    }
    append(out, pcm.data(), count * sizeof(int16_t));
    return true;
  }
  if (op == audio::Clock && (audio_callbacks(w.api) & audio::Position)) {
    uint64_t now;
    if (!in.read(now) || in.left()) return false;
    StreamingAudioClockV1 value{};
    auto f = reinterpret_cast<const StreamingAudioOutputV2 *>(w.api)->clock;
    if (f(w.context, now, &value) == 1) append(out, value);
    return true;
  }
  return false;
}
} // namespace external
