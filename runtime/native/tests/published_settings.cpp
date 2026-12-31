// Standalone C++17 test of the worker-side legacy table negotiation.
#include "../../../modules/client/legacy_settings.h"
#include <cassert>

namespace {
using namespace external;
std::string current = "Off";
int writes;
bool acknowledged = true;

int32_t read_value(void *, const char *key, char *out, uint32_t capacity) {
  if (strcmp(key, "quality") || !capacity || current.size() >= capacity) return -1;
  memcpy(out, current.c_str(), current.size() + 1);
  return int32_t(current.size());
}
int32_t write_value(void *, const char *, const char *value) {
  ++writes;
  if (acknowledged) current = value;
  return 1;
}
LiveTableV1 table{sizeof(table), "core.video-draw.test", nullptr, read_value, write_value};
}

int main() {
  PublishedSettings settings;
  std::vector<std::pair<std::string, std::string>> keys{{"other", "On"}, {"quality", "Off"}};
  assert(!settings.open(table.id, keys));
  settings.lookup = []() -> const LiveTableV1 * { return &table; };
  assert(!settings.open("core.video-draw.other", keys));
  table.size--;
  assert(!settings.open(table.id, keys));
  table.size++;
  table.get = nullptr;
  assert(!settings.open(table.id, keys));
  table.get = read_value;
  table.set = nullptr;
  assert(!settings.open(table.id, keys));
  table.set = write_value;
  current = "On";
  assert(!settings.open(table.id, keys));
  current = "Off";
  assert(settings.open(table.id, keys) == 2);
  assert(!settings.set("other", "Off") && !settings.set("quality", std::string(129, 'X')) && !writes);
  acknowledged = false;
  assert(!settings.set("quality", "Low") && writes == 1);
  acknowledged = true;
  assert(settings.set("quality", "Low") && writes == 2 && current == "Low");
  settings.close();
  assert(!settings.set("quality", "High") && writes == 2);
  keys.resize(31, {"other", ""});
  keys.emplace_back("quality", current);
  assert(settings.open(table.id, keys) == (uint32_t(1) << 31));
  keys.emplace_back("too_many", "");
  assert(!settings.open(table.id, keys) && !settings.set("quality", "High"));
  assert(writes == 2);
}
