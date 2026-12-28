// No worker or display required. Simulate malformed worker replies and a
// callback sink that fills SDL's dummy device.
#include "audio.h"
#include <SDL_audio.h>
#include <atomic>
#include <cassert>
#include <chrono>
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
  } else if (op == audio::Submit) {
    assert(in.size() == 4 && limit == sizeof(submit_result));
    append(out, submit_result);
  } else if (op == audio::Clock) {
    assert(in.size() == 8 && limit == sizeof(clock_value));
    append(out, clock_value);
  } else {
    return false;
  }
  return true;
}

int main() {
  Host h;
  StreamingAudioOutputExV2 table{};
  auto &base = table.output.base;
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
  assert(table.output.clock(&h, 99, &clock) == 0 && !clock.position);
  assert(table.output.clock(&h, 101, &clock) == 1 && clock.position == 12);
  clock_value.rate = 44100;
  assert(table.output.clock(&h, 101, &clock) == 0);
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
}
