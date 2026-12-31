#pragma once
#include <algorithm>
#include <cstdint>
#include <cstring>
#include <string>
#include <utility>
#include <vector>

namespace external {

// Legacy tsuki_live_v1 was designed for a caller in the same process.
// Resolve it only in the image's own worker. No pointer, setting name or
// setting value from this table goes back to the player.
struct LiveTableV1 {
  uint32_t size;
  const char *id;
  void *self;
  int32_t (*get)(void *, const char *, char *, uint32_t);
  int32_t (*set)(void *, const char *, const char *);
};

class PublishedSettings {
  const LiveTableV1 *table = nullptr;
  std::vector<std::string> keys;

  bool matches(const std::string &key, const std::string &value) const {
    if (key.empty() || key.size() > 64 || value.size() > 128) return false;
    char buffer[129];
    memset(buffer, 0xff, sizeof(buffer));
    const auto n = table->get(table->self, key.c_str(), buffer, sizeof(buffer));
    return n == int32_t(value.size()) && !memcmp(buffer, value.c_str(), value.size() + 1);
  }

 public:
  using Export = const LiveTableV1 *(*)();
  Export lookup = nullptr;

  void close() {
    table = nullptr;
    keys.clear();
  }

  // Positions refer only to the selected role's checked Open settings.
  // Confirm each key against the running provider, including its value.
  uint32_t open(const char *id, const std::vector<std::pair<std::string, std::string>> &settings) {
    close();
    if (!lookup || settings.size() > 32) return 0;
    const auto *t = lookup();
    if (!t || t->size != sizeof(*t) || !t->get || !t->set || !t->id || strcmp(t->id, id)) return 0;
    table = t;
    uint32_t mask = 0;
    for (size_t i = 0; i < settings.size(); ++i) {
      const auto &[key, value] = settings[i];
      if (matches(key, value)) {
        keys.push_back(key);
        mask |= uint32_t(1) << i;
      }
    }
    return mask;
  }

  bool set(const std::string &key, const std::string &value) const {
    if (!table || value.size() > 128 || std::find(keys.begin(), keys.end(), key) == keys.end()) return false;
    return table->set(table->self, key.c_str(), value.c_str()) == 1 && matches(key, value);
  }
};
}
