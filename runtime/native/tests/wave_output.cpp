// Run on Windows with a default waveOut device. Only silence is submitted.
// cl /std:c++17 /EHsc /DNOMINMAX /I..\client\include native\tests\wave_output.cpp winmm.lib
#include "../external/wave_output.h"
#include "../external/period_timer.h"
#include <cassert>

using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;

struct Timer {
  Clock::time_point until{};
  bool working = true;
  unsigned calls = 0;
  bool wait(Clock::time_point t) {
    until = t;
    ++calls;
    return working;
  }
};

static void bounds() {
  external::WaveCadence clock;
  assert(!clock.configure(2, 0, 0));
  assert(clock.configure(2, 48000, 480) == 7);
  assert(clock.configure(2, 48000, 960) == 5);
  for (auto rate : {8000u, 12000u, 16000u, 24000u, 48000u}) {
    for (auto n = rate / 400; n <= rate / 10; ++n) {
      const auto count = clock.configure(8, rate, n);
      assert(count >= 2 && count <= 19);
      assert((count - 1) * n <= rate / 10);
      const auto prime = count - (n <= rate / 50 ? 2 : 0);
      assert((prime - 1) * n >= rate / 25 && (prime - 2) * n < rate / 25);
    }
  }
}

static void cadence() {
  external::WaveCadence clock;
  const auto t = Clock::time_point{} + 1s;
  for (auto period : {5ms, 10ms, 20ms}) {
    Timer timer;
    const unsigned frames = unsigned(period.count()) * 48;
    const unsigned prime = 1 + 1920 / frames;
    assert(clock.configure(2, 48000, frames) == prime + 2);
    for (unsigned cycle = 0; cycle < 2; ++cycle) {
      for (unsigned i = 0; i < prime; ++i) {
        assert(!clock.defer(i, t, timer));
        clock.submitted(t);
      }
      const auto first = t + period + 15ms;
      assert(clock.defer(prime, t, timer) && timer.until == t + 10ms);
      assert(clock.defer(prime - 2, first - 1ms, timer) && timer.until == first);
      assert(!clock.defer(prime - 2, first, timer));
      clock.submitted(first + 1ms);
      assert(clock.defer(prime, first + period - 2ms, timer));
      assert(timer.until == first + period); // no accumulated scheduling jitter
      assert(!clock.defer(prime - 3, first + 1ms, timer));
      clock.submitted(first + 1ms);
      assert(clock.defer(prime, first + period, timer));
      assert(timer.until == first + period + 1ms);
      const auto late = first + 3s;
      assert(!clock.defer(prime, late, timer));
      clock.submitted(late);
      assert(clock.defer(prime, late + period - 1ms, timer));
      assert(timer.until == late + period);
      clock.reset();
    }
    // The device alone controls progress when the timer is unavailable.
    timer = {};
    timer.working = false;
    for (unsigned i = 0; i < prime; ++i) clock.submitted(t);
    assert(clock.defer(prime, t, timer));
    assert(clock.capacity() == prime);
    assert(!clock.defer(prime - 1, t, timer) && timer.calls == 1);
    clock.reset();
    assert(clock.capacity() == prime);
  }
  Timer timer;
  assert(clock.configure(2, 48000, 961) == 3);
  for (unsigned i = 0; i < 32; ++i) {
    clock.submitted(t);
    assert(!clock.defer(2, t, timer));
  }
  assert(!timer.calls);
}

int main() {
  using external::WaveOutput;
  using State = WaveOutput::State;
  bounds();
  cadence();
  WaveOutput output;
  external::PeriodTimer timer;
  assert(output.wait(timer) == State::Lost);
  assert(!output.clear());
  assert(!output.open(9, 48000, 480));
  assert(!output.open(2, 44100, 480));
  assert(!output.open(2, 48000, 119));
  assert(!output.open(2, 48000, 4801));
  for (uint32_t frames : {240u, 480u, 960u}) {
    external::Bytes silence(frames * 4);
    assert(output.open(2, 48000, frames));
    assert(!output.open(2, 48000, frames));
    assert(!output.write({}));
    for (int pass = 0; pass < 3; ++pass) {
      if (pass == 2) {
        output.close();
        assert(output.open(2, 48000, frames));
      }
      Timer unavailable;
      unavailable.working = false;
      auto ready = [&] { return pass == 2 ? output.wait(unavailable) : output.wait(timer); };
      assert(ready() == State::Available);
      auto start = Clock::now();
      for (int i = 0; i < 48; ++i) {
        State state;
        do state = ready(); while (state == State::Pending);
        assert(state == State::Available);
        assert(output.write(silence));
      }
      // Only one attempt to create a missing timer per device.
      if (pass == 2) assert(unavailable.calls == 1);
      // Even a full ring cannot account for more than 11 periods here.
      assert(Clock::now() - start >= std::chrono::milliseconds(350 * frames / 480));
      if (pass < 2) assert(output.clear());
    }
    output.close();
    assert(!output.write(silence));
    assert(output.wait(timer) == State::Lost);
    std::printf("WinMM %u stereo frames: 144 periods, timer fallback, reset and close passed\n", frames);
  }
}
