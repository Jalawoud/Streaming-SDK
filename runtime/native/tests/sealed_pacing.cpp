// Test-only transport entry points for the ordinary SDK pacing broker.
// This harness is linked with pacing_host.c. Only the worker maps the policy.
#include "../../../modules/client/pacing_broker.h"
#include "../../../modules/client/sdk_worker.h"
#include "../../../modules/client/pacing_provider.h"
#include "../../../modules/client/provider_settings.h"
#include <chrono>
#include <cstdint>
extern "C" int streaming_pacing_broker_bind(void *, const uint8_t *, size_t, uint64_t (*)());
extern "C" int exercise_pacing(const StreamingPacingV1 *, int);
namespace {
decltype(&streaming_sdk_start) start_worker;
decltype(&streaming_sdk_call) ask_worker;
decltype(&streaming_sdk_stop) stop_worker;
uint64_t clock_us() {
  return std::chrono::duration_cast<std::chrono::microseconds>(
      std::chrono::steady_clock::now().time_since_epoch()).count();
}
}
extern "C" void *streaming_sdk_start(const char *owner, const void *path) {
  return start_worker(owner, path);
}
extern "C" int streaming_sdk_call(void *handle, const void *in, size_t len, void *out, size_t cap) {
  return ask_worker(handle, in, len, out, cap);
}
extern "C" void streaming_sdk_stop(void *handle) { stop_worker(handle); }
extern "C" __attribute__((visibility("default"))) int test_sealed_pacing(
    const char *path, decltype(start_worker) start, decltype(ask_worker) ask,
    decltype(stop_worker) stop) {
  start_worker = start;
  ask_worker = ask;
  stop_worker = stop;
  auto *handle = streaming_pacing_broker_load_external(path);
  if (!handle) return -1;
  const uint8_t bindings[8] = {};
  const StreamingSettingV1 settings[] = {{"graph_line_width", "2"}, {nullptr, nullptr}};
  auto get = reinterpret_cast<StreamingGetPacingV1>(
      streaming_pacing_broker_symbol(handle, "streaming_get_pacing_v1"));
  auto configure = reinterpret_cast<StreamingConfigurePacingV1>(
      streaming_pacing_broker_symbol(handle, "streaming_configure_pacing_v1"));
  int result = -2;
  if (get && configure && streaming_pacing_broker_bind(handle, bindings, sizeof(bindings), clock_us)
      && !configure(settings)) result = exercise_pacing(get(), 1);
  streaming_pacing_broker_unload(handle);
  return result;
}
