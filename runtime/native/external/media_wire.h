#pragma once
#include "media.h"

namespace external {
enum Operation : uint32_t { Inspect, Open, Close, Reset, Release, Filter, LocalFeedback,
                            Bind = 7, Support = 8, ApplySettings = 9, WithReport = 64,
                            MapFilter = 65, MappedFilter = 66, MapLayer = 67 };

// Inspect flags on filter and draw roles only. A published table also
// returns a 32-bit positional mask on a successful graphics Open.
constexpr uint64_t AppliesSettings = UINT64_C(1) << 63;
constexpr uint64_t PublishesSettings = UINT64_C(1) << 62;
constexpr uint64_t WrapsFilter = UINT64_C(1) << 61;

inline bool is_input(const std::string &contract) {
  return contract == "controller-source/1" || contract == "desktop-input/1" ||
         contract == "session-hooks/1";
}

// Optional draw/source Open tag before the settings list. No value is a
// possible key length. Older workers reject these requests at get_string.
constexpr uint32_t DrawGL21 = 0x474c3231, DrawGLES = 0x474c4553, SourcePixels = 0x5049584c;

inline bool put_string(Bytes &out, const char *text) {
  if (!text) return false;
  size_t n = std::strlen(text);
  if (n > 65536 || out.size() + sizeof(uint32_t) + n > LIMIT) return false;
  append(out, uint32_t(n));
  append(out, text, n);
  return true;
}

inline bool get_string(Reader &in, std::string &text) {
  uint32_t size;
  if (!in.read(size) || size > 65536 || size > in.left()) return false;
  text.resize(size);
  return in.read(text.data(), size) && text.find('\0') == std::string::npos;
}
} // namespace external
