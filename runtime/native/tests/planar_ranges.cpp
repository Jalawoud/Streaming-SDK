// Build with c++ -std=c++17 -Wall -Wextra -Werror -Iclient/include.
// Independent of SDL or a display. Exercise both ends of the private codec.
#include "../external/planes.h"
#include <algorithm>
#include <cassert>
#include <cstdio>

int main() {
  using namespace external;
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
  std::puts("planar range round trips and rejected responses passed");
}
