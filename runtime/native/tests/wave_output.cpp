// Run on Windows with a default waveOut device. Only silence is submitted.
// cl /std:c++17 /EHsc /DNOMINMAX /I..\client\include native\tests\wave_output.cpp winmm.lib
#include "../external/wave_output.h"
#include <cassert>

int main() {
  using external::WaveOutput;
  using State = WaveOutput::State;
  WaveOutput output;
  assert(output.wait() == State::Lost);
  assert(!output.clear());
  assert(!output.open(9, 48000, 480));
  assert(!output.open(2, 44100, 480));
  assert(!output.open(2, 48000, 119));
  assert(!output.open(2, 48000, 4801));
  assert(!WaveOutput::capacity(2, 0, 0));
  assert(WaveOutput::capacity(2, 48000, 480) == 5);
  assert(WaveOutput::capacity(2, 48000, 960) == 3);
  for (auto rate : {8000u, 12000u, 16000u, 24000u, 48000u}) {
    for (auto n = rate / 400; n <= rate / 10; ++n) {
      const auto count = WaveOutput::capacity(8, rate, n);
      assert(count >= 2 && count <= 17);
      assert((count - 1) * n >= rate / 25 && (count - 1) * n <= rate / 10);
      assert((count - 2) * n < rate / 25);
    }
  }
  for (uint32_t frames : {480u, 960u}) {
    external::Bytes silence(frames * 4);
    assert(output.open(2, 48000, frames));
    assert(!output.open(2, 48000, frames));
    assert(!output.write({}));
    for (int pass = 0; pass < 3; ++pass) {
      assert(output.wait() == State::Available);
      auto start = std::chrono::steady_clock::now();
      for (int i = 0; i < 32; ++i) {
        State state;
        do state = output.wait(); while (state == State::Pending);
        assert(state == State::Available);
        assert(output.write(silence));
      }
      // A queue that silently discards whole frames would run too fast.
      assert(std::chrono::steady_clock::now() - start >= std::chrono::milliseconds(250 * frames / 480));
      if (pass < 2) assert(output.clear());
    }
    output.close();
    assert(!output.write(silence));
    assert(output.wait() == State::Lost);
    std::printf("WinMM %u stereo frames: 96 periods, reset and close passed\n", frames);
  }
}
