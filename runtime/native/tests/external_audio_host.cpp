// No worker or display required. Simulate malformed worker replies and a
// callback sink that fills SDL's dummy device.
#include "audio.h"
#include <SDL_audio.h>
#include <atomic>
#include <cassert>
#include <chrono>
#include <cstring>
#include <thread>

using namespace external;
static uint32_t period_frames;
static int32_t submit_result;
static StreamingAudioClockV1 clock_value;
static std::atomic<unsigned> renders;
static std::atomic<bool> short_period;
static std::atomic<bool> unplug;

// Inject a single lost device while still using SDL's real queue.
extern "C" SDL_AudioStatus SDLCALL SDL_GetAudioDeviceStatus(SDL_AudioDeviceID id) {
  assert(id);
  return unplug.exchange(false) ? SDL_AUDIO_STOPPED : SDL_AUDIO_PLAYING;
}

bool external::call(void *, uint32_t op, const Bytes &in, Bytes &out, size_t limit) {
  if (op == audio::Period) {
    assert(in.empty() && limit == sizeof(period_frames));
    append(out, period_frames);
  } else if (op == audio::Render) {
    assert(in.empty() && limit == period_frames * 4);
    out.resize(limit - (short_period ? 1 : 0));
    ++renders;
  } else {
    return false;
  }
  return true;
}

extern "C" bool streaming_external_active(const void *) { return true; }
bool external::with_report(void *, uint32_t, Buffer, Buffer, Bytes &, size_t) { return false; }

bool external::transfer(void *, uint32_t op, Buffer metadata, Buffer payload, Bytes &out, size_t limit) {
  assert(!metadata.size && payload.data);
  if (op == audio::Submit) {
    assert(payload.size == 4 && limit == sizeof(submit_result));
    append(out, submit_result);
  } else if (op == audio::Clock) {
    assert(payload.size == 8 && limit == sizeof(clock_value));
    append(out, clock_value);
  } else {
    return false;
  }
  return true;
}

int main([[maybe_unused]] int argc, [[maybe_unused]] char **argv) {
  Host h;
  StreamingAudioOutputMetricsV2 table{};
  auto &output = table.output.output;
  auto &base = output.base;
  assert(!audio_table(table, 0));
  assert(!audio_table(table, audio::Samples | audio::Position));
  assert(audio_table(table, audio::Samples));
  base.capabilities = STREAMING_ROLE_V2;
  assert(!audio_table(table, audio::Samples));
  assert(audio_table(table, audio::Samples | audio::Position));
  StreamingOpenV1 info{};
  info.channels = 2;
  info.rate = 48000;
  period_frames = 4801;
  assert(!audio_open(h, info) && !h.extra);
  period_frames = 119;
  assert(!audio_open(h, info) && !h.extra);
  period_frames = 480;
  assert(audio_open(h, info));
  int16_t pcm[] = {123, -456};
  assert(base.audio(&h, pcm, 5761) < 0);
  assert(base.audio(&h, pcm, 1) == 0);
  submit_result = 1;
  assert(base.audio(&h, pcm, 1) == 1);
  submit_result = 2;
  assert(base.audio(&h, pcm, 1) < 0);
  StreamingAudioClockV1 clock{};
  clock_value = {12, 100, 48000, 1};
  assert(output.clock(&h, 99, &clock) == 0 && !clock.position);
  assert(output.clock(&h, 101, &clock) == 1 && clock.position == 12);
  // A refill between request and reply is valid. A timestamp after the
  // reply is invalid even if the caller consumes the report much later.
  auto cached = [&](uint64_t stamp, uint64_t received, uint64_t now) {
    h.report.sampled = 100;
    h.report.clock_received = received;
    h.report.clock_ready = true;
    h.report.clock = {25, stamp, 48000, 1};
    const auto ok = output.clock(&h, now, &clock);
    assert(!h.report.clock_ready);
    return ok;
  };
  assert(cached(98, 103, 104) == 1);
  assert(cached(102, 103, 104) == 1 && clock.time_us == 102);
  assert(cached(103, 103, 103) == 1);
  assert(cached(104, 103, 150) == 0);
  assert(cached(98, 99, 104) == 0);
  assert(cached(102, 105, 104) == 0);
  assert(cached(0, 103, 104) == 0);
  clock_value.rate = 44100;
  assert(output.clock(&h, 101, &clock) == 0);
  audio_reset(h);
  using namespace std::chrono_literals;
  for (int i = 0; renders < 3 && i < 500; ++i) std::this_thread::sleep_for(1ms);
  assert(renders >= 3);
  submit_result = 0;
  unplug = true;
  for (int i = 0; unplug && i < 500; ++i) std::this_thread::sleep_for(1ms);
  assert(!unplug);
  const auto previous = renders.load();
  for (int i = 0; renders <= previous && i < 500; ++i) std::this_thread::sleep_for(1ms);
  assert(renders > previous && base.audio(&h, pcm, 1) == 0);
  short_period = true;
  for (int i = 0; base.audio(&h, pcm, 1) == 0 && i < 500; ++i) std::this_thread::sleep_for(1ms);
  assert(base.audio(&h, pcm, 1) < 0);
  audio_close(h);
  assert(!h.extra);
#ifdef _WIN32
  // Explicit opt-in for a machine with a default waveOut device. The
  // render stub returns silence, never the submit probe values above.
  if (argc == 2 && !std::strcmp(argv[1], "--test-winmm")) {
    const StreamingSettingV1 selected[] = {{"backend", "WinMM"}, {nullptr, nullptr}};
    info.settings = selected;
    for (auto frames : {240u, 480u, 960u}) {
      period_frames = frames;
      renders = 0;
      short_period = false;
      assert(audio_open(h, info));
      for (unsigned n : {4u, 8u}) {
        for (int i = 0; renders < n && i < 500; ++i) std::this_thread::sleep_for(1ms);
        assert(renders >= n && base.audio(&h, pcm, 1) == 0);
        audio_reset(h);
      }
      short_period = true;
      for (int i = 0; base.audio(&h, pcm, 1) == 0 && i < 500; ++i)
        std::this_thread::sleep_for(1ms);
      assert(base.audio(&h, pcm, 1) < 0);
      audio_close(h);
      assert(!h.extra);
    }
  }
#endif
}
