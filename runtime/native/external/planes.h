#pragma once
#include "media.h"

// Every range refers to this call's host-owned frame, never to a cache.
namespace external::planes {
constexpr size_t block = 4096;
constexpr uint32_t tag = 0x31524753u, list_tag = 0x32524753u;
constexpr size_t max_runs = 64;

// A single span keeps the original wire format. In a list, start is the
// run count and bytes is the sum of the payload lengths after the table.
struct Range {
  uint32_t version, start, bytes;
};
struct Run {
  uint32_t start, bytes;
};
static_assert(sizeof(Range) == 12 && sizeof(Run) == 8);
static_assert(sizeof(Range) + max_runs * sizeof(Run) < block);

// Separate distant changes such as a luma overlay and a chroma correction.
// Collapse excessive fragmentation back to one span or the full picture.
inline void compact(const uint8_t *before, Bytes &out) {
  const auto size = out.size();
  if (size > LIMIT) return;
  Run runs[max_runs];
  size_t count = 0, changed = 0;
  for (size_t pos = 0; pos < size; pos += block) {
    const auto n = size - pos < block ? size - pos : block;
    if (!memcmp(before + pos, out.data() + pos, n)) continue;
    if (!count || (count < max_runs && runs[count - 1].start + runs[count - 1].bytes < pos))
      runs[count++] = {uint32_t(pos), 0};
    Run &last = runs[count - 1];
    changed -= last.bytes;
    last.bytes = uint32_t(pos + n - last.start);
    changed += last.bytes;
    if (changed + sizeof(Range) > size * 3 / 4) return;
  }
  if (!count) {
    out.clear();
    return;
  }
  if (size < 2 * block) return;
  const size_t table = count == 1 ? 0 : count * sizeof(Run);
  size_t offset = sizeof(Range) + table;
  if (offset + changed > size * 3 / 4) return;
  // At least one unchanged block separates runs, larger than the whole
  // header. Moving a payload cannot overwrite a later source run.
  for (size_t i = 0; i < count; ++i) {
    memmove(out.data() + offset, out.data() + runs[i].start, runs[i].bytes);
    offset += runs[i].bytes;
  }
  const Range header = count == 1 ? Range{tag, runs[0].start, runs[0].bytes}
                                  : Range{list_tag, uint32_t(count), uint32_t(changed)};
  memcpy(out.data(), &header, sizeof(header));
  if (table) memcpy(out.data() + sizeof(header), runs, table);
  out.resize(offset);
}

// Validate every offset and the entire length before the first host write.
inline bool apply(uint8_t *pixels, size_t capacity, const uint8_t *data, size_t length) {
  if (!length) return true;
  if (capacity > LIMIT) return false;
  if (length == capacity) {
    memcpy(pixels, data, length);
    return true;
  }
  Reader in(data, length);
  Range header;
  if (capacity < 2 * block || length > capacity * 3 / 4 || !in.read(header)) return false;
  Run runs[max_runs];
  size_t count = 1;
  if (header.version == tag) {
    runs[0] = {header.start, header.bytes};
  } else if (header.version == list_tag) {
    count = header.start;
    if (count < 2 || count > max_runs || !in.read(runs, count * sizeof(Run))) return false;
  } else return false;
  if (header.bytes != in.left()) return false;
  size_t available = header.bytes, end = 0;
  for (size_t i = 0; i < count; ++i) {
    const auto &r = runs[i];
    if (!r.bytes || r.bytes > available || r.start > capacity ||
        r.bytes > capacity - r.start || (i && r.start <= end) || r.start % block ||
        (r.bytes != capacity - r.start && r.bytes % block)) return false;
    end = r.start + r.bytes;
    available -= r.bytes;
  }
  if (available) return false;
  for (size_t i = 0; i < count; ++i)
    memcpy(pixels + runs[i].start, in.take(runs[i].bytes), runs[i].bytes);
  return true;
}
} // namespace external::planes
