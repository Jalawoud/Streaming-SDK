#pragma once
#include "media.h"

// A filter receives exactly one complete frame with a host-owned identity.
// It may return unchanged, a complete replacement, or one bounded span of
// that same frame. A span never refers to pixels from an earlier callback.
namespace external::planes {
constexpr size_t block = 4096;
constexpr uint32_t tag = 0x31524753u;
struct Range {
  uint32_t version, start, bytes;
};
static_assert(sizeof(Range) == 12);

// Worker side. Keep one contiguous span only when it saves at least 25%.
// A dense operation normally compares just its first and last blocks.
inline void compact(const uint8_t *before, Bytes &out) {
  const auto size = out.size();
  size_t first = 0, end = size;
  while (size - first >= block && !memcmp(before + first, out.data() + first, block))
    first += block;
  if (size - first < block &&
      (first == size || !memcmp(before + first, out.data() + first, size - first))) {
    out.clear();
    return;
  }
  while (end > first) {
    const size_t tail = end % block ? end % block : block;
    if (memcmp(before + end - tail, out.data() + end - tail, tail)) break;
    end -= tail;
  }
  const auto count = end - first;
  if (size < 2 * block || count + sizeof(Range) > size * 3 / 4) return;
  const Range range{tag, uint32_t(first), uint32_t(count)};
  memmove(out.data() + sizeof(range), out.data() + first, count);
  memcpy(out.data(), &range, sizeof(range));
  out.resize(sizeof(range) + count);
}

// Host side. Finish validating the complete reply before the first write.
// Smaller replies cannot change the allocation, schedule or frame metadata.
inline bool apply(uint8_t *pixels, size_t capacity, const uint8_t *data, size_t length) {
  if (!length) return true;
  if (length == capacity) {
    memcpy(pixels, data, length);
    return true;
  }
  Reader in(data, length);
  Range range;
  if (capacity < 2 * block || length > capacity * 3 / 4 || !in.read(range) ||
      range.version != tag || range.bytes != in.left() || !range.bytes ||
      range.start > capacity || range.bytes > capacity - range.start ||
      range.start % block || (range.bytes != capacity - range.start && range.bytes % block))
    return false;
  memcpy(pixels + range.start, in.take(range.bytes), range.bytes);
  return true;
}
} // namespace external::planes
