#pragma once
#include "provider_clock.h"
#include "../../client/include/plugin_api.h"
#include <cstring>
#include <string>
#include <vector>
#include <atomic>
#include <deque>

namespace external::apis {
inline std::atomic<uint64_t> origin{0};

inline uint64_t frame_clock() {
  const auto base = origin.load(std::memory_order_relaxed), now = monotonic_us();
  return now > base ? now - base : 0;
}

// Only the library already selected for this worker can provide a table.
// No paths, symbols, application addresses or foreign plugin pointers are
// imported. A dependency without exports still contributes its release.
inline bool bind_image(const char *contract, const uint8_t *data, size_t bytes,
                       StreamingGetApiV1 get, StreamingBindApisV1 bind_apis) try {
  auto read = [&](auto &value) {
    if (bytes < sizeof(value)) return false;
    std::memcpy(&value, data, sizeof(value));
    data += sizeof(value);
    bytes -= sizeof(value);
    return true;
  };
  uint64_t base;
  uint32_t count;
  if (!read(base) || !read(count) || count > 16) return false;
  // Related roles may bind at different times in a shared worker. Keep
  // the first sample so measurement jitter cannot wind the clock back.
  uint64_t initial = 0;
  origin.compare_exchange_strong(initial, base, std::memory_order_relaxed);
  std::deque<std::string> strings;
  auto text = [&](const char *&out) {
    uint32_t length;
    if (!read(length) || !length || length > 65536 || length > bytes ||
        std::memchr(data, 0, length)) return false;
    auto &s = strings.emplace_back(reinterpret_cast<const char *>(data), length);
    data += length;
    bytes -= length;
    out = s.c_str();
    return true;
  };
  auto resolve = [&](StreamingImportV1 &item) {
    uint32_t major;
    if (!get || !text(item.name) || !text(item.api_version) || !read(major)) return false;
    item.table = get(item.name, item.api_version);
    return item.table && item.table->major == major && item.table->size >= sizeof(StreamingApiV1);
  };
  for (uint32_t i = 0; i < count; ++i) {
    StreamingImportV1 item{};
    if (!resolve(item)) return false;
  }
  if (!read(count) || count > 256) return false;
  std::vector<StreamingImportV1> entries;
  for (uint32_t i = 0; i < count; ++i) {
    StreamingImportV1 item{};
    item.size = sizeof(item);
    uint32_t exports;
    if (!text(item.source) || !text(item.release) || !read(exports) || exports > 16) return false;
    if (!exports) entries.push_back(item);
    for (uint32_t j = 0; j < exports; ++j) {
      if (!resolve(item)) return false;
      entries.push_back(item);
    }
  }
  if (bytes) return false;
  StreamingCoreV1 core{1, sizeof(StreamingCoreV1), frame_clock};
  return !bind_apis || bind_apis(contract, &core, entries.data(), uint32_t(entries.size())) == 0;
} catch (...) {
  return false;
}
} // namespace external::apis
