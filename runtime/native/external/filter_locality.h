#pragma once
#include <cstdint>
#ifdef __linux__
#include <sched.h>
#include <unistd.h>
#endif

namespace external {
// The presenter chooses two logical CPUs of the same core. No CPU index
// supplied by a worker is ever applied in the player. {0, 0} is disabled.
struct FilterPair { uint32_t first, second; };
static_assert(sizeof(FilterPair) == 8);

// For a high-rate paired GPU filter the two threads hand the same large
// frame back and forth synchronously. Keep that short exchange local on
// SMT systems, without changing process priority, other threads, or an
// existing affinity policy. Scheduling hints are always optional.
class FilterLocality {
#ifdef __linux__
  cpu_set_t previous{}, selected{};
  bool changed = false;
#endif
 public:
  FilterLocality() = default;
  FilterLocality(const FilterLocality &) = delete;
  FilterLocality &operator=(const FilterLocality &) = delete;
  void enter(FilterPair pair) {
#ifdef __linux__
    if (pair.first >= pair.second || pair.second >= CPU_SETSIZE || changed ||
        sched_getaffinity(0, sizeof(previous), &previous) ||
        !CPU_ISSET(pair.first, &previous) || !CPU_ISSET(pair.second, &previous) ||
        CPU_COUNT(&previous) < 4) return;
    // A process manager may have applied a narrower mask since open.
    static const long online = sysconf(_SC_NPROCESSORS_ONLN);
    if (CPU_COUNT(&previous) != online) return;
    CPU_ZERO(&selected);
    CPU_SET(pair.first, &selected);
    CPU_SET(pair.second, &selected);
    changed = sched_setaffinity(0, sizeof(selected), &selected) == 0;
#else
    (void)pair;
#endif
  }
  ~FilterLocality() {
#ifdef __linux__
    // Respect any external change during the callback.
    cpu_set_t current{};
    if (changed && !sched_getaffinity(0, sizeof(current), &current) && CPU_EQUAL(&current, &selected))
      sched_setaffinity(0, sizeof(previous), &previous);
#endif
  }
};
} // namespace external
