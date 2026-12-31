// Build with c++ -std=c++17 -Wall -Wextra -Werror -Iclient/include.
// Independent of SDL or a display. Exercise both ends of the private codec.
#include "../external/planes.h"
#include "../external/filter_locality.h"
#include <algorithm>
#include <cassert>
#include <cstdio>

#ifdef __linux__
static void check_locality() {
  auto current = [] {
    cpu_set_t mask{};
    assert(!sched_getaffinity(0, sizeof(mask), &mask));
    return mask;
  };
  const auto before = current();
  if (CPU_COUNT(&before) < 4 || CPU_COUNT(&before) != sysconf(_SC_NPROCESSORS_ONLN)) return;
  unsigned first = 0;
  while (!CPU_ISSET(first, &before)) ++first;
  unsigned second = first + 1;
  while (!CPU_ISSET(second, &before)) ++second;
  const external::FilterPair pair{first, second};
  cpu_set_t reduced{};
  CPU_SET(first, &reduced);
  CPU_SET(second, &reduced);
  {
    external::FilterLocality guard;
    guard.enter(pair);
    const auto selected = current();
    assert(CPU_EQUAL(&reduced, &selected));
  }
  const auto restored = current();
  assert(CPU_EQUAL(&before, &restored));
  // A new external policy during a callback wins, including later calls.
  unsigned third = second + 1;
  while (!CPU_ISSET(third, &before)) ++third;
  CPU_SET(third, &reduced);
  {
    external::FilterLocality guard;
    guard.enter(pair);
    assert(!sched_setaffinity(0, sizeof(reduced), &reduced));
  }
  const auto policy = current();
  assert(CPU_EQUAL(&reduced, &policy));
  {
    external::FilterLocality guard;
    guard.enter(pair);
    const auto unchanged = current();
    assert(CPU_EQUAL(&policy, &unchanged));
  }
  assert(!sched_setaffinity(0, sizeof(before), &before));
  std::puts("filter scheduling and affinity restoration passed");
}
#endif

int main() {
  using namespace external;
#ifdef __linux__
  check_locality();
#endif
  for (size_t size : {1, 4095, 4096, 8191, 8192, 8193, 98304, 3110400}) {
    Bytes original(size, 0x35);
    for (size_t offset : {size_t{0}, size / 2, size - 1, size}) {
      Bytes desired = original;
      if (offset < size) desired[offset] ^= 0x80;
      auto packet = desired;
      planes::compact(original.data(), packet);
      if (offset == size) assert(packet.empty());
      if (size >= 98304 && offset != size)
        assert(packet.size() <= 4096 + sizeof(planes::Range));
      auto output = original;
      assert(planes::apply(output.data(), output.size(), packet.data(), packet.size()));
      assert(output == desired);
    }
    auto full = original;
    for (auto &pixel : full) pixel ^= 17;
    auto packet = full;
    planes::compact(original.data(), packet);
    assert(packet == full);
    assert(planes::apply(original.data(), size, packet.data(), packet.size()));
    assert(original == full);
  }
  auto rejected = [](uint32_t tag, uint32_t start, uint32_t size, size_t supplied) {
    Bytes pixels(65536, 91);
    Bytes packet;
    append(packet, planes::Range{tag, start, size});
    packet.resize(packet.size() + supplied, 0);
    assert(!planes::apply(pixels.data(), pixels.size(), packet.data(), packet.size()));
    assert(std::all_of(pixels.begin(), pixels.end(), [](auto p) { return p == 91; }));
  };
  rejected(0, 0, 4096, 4096);
  rejected(planes::tag, 4096, 4096, 4095);
  rejected(planes::tag, 1, 4096, 4096);
  rejected(planes::tag, 4096, 4095, 4095);
  rejected(planes::tag, 0, 0, 0);
  rejected(planes::tag, 65536, 4096, 4096);
  rejected(planes::tag, UINT32_MAX, UINT32_MAX, 1);
  rejected(planes::tag, 0, 57344, 57344);
  // Odd tail, first and last plane edits, and a fragmented picture over
  // the descriptor count limit. Compare every destination byte.
  for (const size_t size : {98305u, 3110400u, 49766400u}) {
    const Bytes base(size, 17);
    auto desired = base;
    desired.front() ^= 3;
    desired[size / 2] ^= 4;
    desired.back() ^= 5;
    Bytes packet = desired, output = base;
    planes::compact(base.data(), packet);
    assert(packet.size() <= sizeof(planes::Range) + 3 * (planes::block + sizeof(planes::Run)));
    assert(planes::apply(output.data(), size, packet.data(), packet.size()));
    assert(output == desired);
    std::printf("sparse first/middle/last picture=%zu reply=%zu\n", size, packet.size());
    for (size_t pos = 0; pos < size; pos += 2 * planes::block) desired[pos] ^= 127;
    packet = desired;
    output = base;
    planes::compact(base.data(), packet);
    assert(planes::apply(output.data(), size, packet.data(), packet.size()));
    assert(output == desired);
  }
  auto malformed = [](uint32_t count, uint32_t bytes, planes::Run last) {
    Bytes base(65536, 19), pixels = base, packet;
    append(packet, planes::Range{planes::list_tag, count, bytes});
    append(packet, planes::Run{4096, 8192});
    append(packet, last);
    packet.resize(packet.size() + 12288, 77);
    assert(!planes::apply(pixels.data(), pixels.size(), packet.data(), packet.size()));
    assert(pixels == base);
  };
  malformed(0, 12288, {16384, 4096});
  malformed(1, 12288, {16384, 4096});
  malformed(65, 12288, {16384, 4096});
  malformed(2, 12287, {16384, 4096});
  malformed(2, 12288, {8192, 4096});
  malformed(2, 12288, {12288, 4096});
  malformed(2, 12288, {16385, 4096});
  malformed(2, 12288, {16384, 8192});
  malformed(2, 12288, {16384, 4095});
  malformed(2, 12288, {65536, 4096});
  malformed(2, 12288, {UINT32_MAX, 4096});
  malformed(2, 12288, {16384, 0});
  std::puts("planar range round trips and rejected responses passed");
}
