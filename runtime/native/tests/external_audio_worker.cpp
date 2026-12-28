// Exercise the plugin-side SDL adapter without opening a physical device.
#include "audio.h"
#include <SDL_audio.h>
#include <cassert>
#include <cmath>

using namespace external;
static SDL_AudioDeviceID device;
static void *open_output(const StreamingOpenV1 *info) {
  SDL_AudioSpec spec{}, got{};
  spec.channels = Uint8(info->channels);
  spec.freq = int(info->rate);
  spec.format = AUDIO_F32SYS;
  spec.samples = 480;
  spec.callback = [](void *, Uint8 *data, int bytes) {
    assert(bytes == 480 * 2 * int(sizeof(float)));
    auto out = reinterpret_cast<float *>(data);
    out[0] = 0.5f;
    out[1] = -1.f;
    out[2] = 1.25f;
    out[3] = NAN;
  };
  assert(SDL_AudioInit(nullptr) == 0);
  assert(!SDL_OpenAudioDevice(nullptr, 1, &spec, &got, 0));
  assert(!SDL_OpenAudioDevice("other", 0, &spec, &got, 0));
  device = SDL_OpenAudioDevice(nullptr, 0, &spec, &got, 0);
  assert(device && got.samples == 480 && got.format == AUDIO_F32SYS);
  SDL_PauseAudioDevice(device, 0);
  return &device;
}

int main() {
  StreamingMediaV1 api{};
  api.open = open_output;
  api.reset = [](void *) { SDL_PauseAudioDevice(device, 1); };
  api.close = [](void *) { SDL_CloseAudioDevice(device); SDL_AudioQuit(); };
  assert(!audio_callbacks(&api));
  api.audio = [](void *, const int16_t *pcm, uint32_t frames) -> int32_t {
    assert(frames == 1 && pcm[0] == 123 && pcm[1] == -456);
    return 0;
  };
  assert(audio_callbacks(&api) == audio::Samples);
  Worker w{&api};
  StreamingOpenV1 info{};
  info.channels = 2;
  info.rate = 48000;
  assert(audio_open(w, info));
  Bytes in, out;
  auto request = [&](uint32_t op) {
    out.clear();
    Reader input(in);
    return audio_call(w, op, input, out);
  };
  assert(request(audio::Period));
  uint32_t samples;
  assert(Reader(out).read(samples) && samples == 480);
  assert(request(audio::Render) && out.size() == 480 * 4);
  int16_t values[4];
  assert(Reader(out).read(values) && values[0] == 16384 && values[1] == -32768 &&
         values[2] == 32767 && values[3] == 0);
  assert(audio_reset(w) && request(audio::Render) && out == Bytes(480 * 4, 0));
  append(in, int16_t(123));
  assert(!request(audio::Submit));
  append(in, int16_t(-456));
  assert(request(audio::Submit));
  audio_close(w);
  assert(!w.context && !w.extra);
}
