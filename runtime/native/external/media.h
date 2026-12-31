#pragma once

#include "draw_provider.h"
#ifdef STREAMING_APPLE_SURFACE_WORKER
#include <IOSurface/IOSurface.h>
#endif
#include <cstring>
#include <string>
#include <type_traits>
#include <vector>

// Local, same-architecture IPC only. Keep these structures private: the
// public plugin ABI remains media_provider.h. Send values, never pointers,
// library handles or function tables. Check the complete reply before use.
namespace external {
using Bytes = std::vector<uint8_t>;
constexpr size_t LIMIT = 64u << 20;

// Policy-only tables cannot request another role's data callbacks.
inline bool planning_only(const StreamingMediaV1 *api) {
  return !api->reset && !api->send && !api->receive && !api->submit &&
         !api->filter && !api->controllers && !api->audio && !api->desktop;
}

inline void append(Bytes &dst, const void *data, size_t size) {
  if (!size) return;
  auto p = static_cast<const uint8_t *>(data);
  dst.insert(dst.end(), p, p + size);
}

template <typename T>
void append(Bytes &dst, const T &value) {
  static_assert(std::is_trivially_copyable_v<T> && !std::is_pointer_v<T>);
  append(dst, &value, sizeof(value));
}

class Reader {
  const uint8_t *cursor;
  size_t remaining;

 public:
  explicit Reader(const Bytes &bytes) : cursor(bytes.data()), remaining(bytes.size()) {}
  Reader(const uint8_t *data, size_t size) : cursor(data), remaining(size) {}
  size_t left() const { return remaining; }
  const uint8_t *take(size_t size) {
    if (size > remaining) return nullptr;
    const uint8_t *p = cursor;
    if (size) cursor += size;
    remaining -= size;
    return p;
  }
  bool read(void *data, size_t size) {
    if (!size) return true;
    const uint8_t *p = take(size);
    if (!p) return false;
    memcpy(data, p, size);
    return true;
  }
  template <typename T>
  bool read(T &value) {
    static_assert(std::is_trivially_copyable_v<T> && !std::is_pointer_v<T>);
    return read(&value, sizeof(value));
  }
};

// Fields below are process-local, never copied across the boundary.
struct Host {
  void *channel = nullptr;
  uint32_t instance = 0;
  std::string contract;
  uint32_t backend = 0;
  uint32_t capabilities = 0;
  uint64_t callbacks = 0;
  std::vector<StreamingSupportedV1> next;
  uint32_t claims = 0;
  uint32_t draw_links[8]{};
  void *device = nullptr;
  void *extra = nullptr;
  // Only the submitting thread touches reports. The hardware audio
  // callback never enters this adapter. Consume each sample at most once.
  bool audio_reports = false;
  struct {
    uint64_t sampled = 0;
    uint64_t clock_received = 0;
    bool clock_ready = false, pulse_ready = false;
    StreamingAudioClockV1 clock{};
    StreamingLocalFeedbackV1 pulse{};
  } report;
};

struct Worker {
#ifdef STREAMING_APPLE_SURFACE_WORKER
  bool gpu_effect = false;
  int (*prepare_metal)(void *) = nullptr;
  int32_t (*metal)(void *, const StreamingDrawFrameV1 *, IOSurfaceRef, IOSurfaceRef) = nullptr;
#endif
  const StreamingMediaV1 *api = nullptr;
  void *context = nullptr;
  void *extra = nullptr;
  StreamingPadTelemetryV1 pad_telemetry = nullptr;
  uint64_t pad_telemetry_generation = 0;
};

// Operations 0..9 are reserved for lifecycle and base callbacks. Each
// contract assigns its own operation numbers from 10 upwards. Calls on
// one library are serialized, including those from other threads.
bool call(void *ctx, uint32_t op, const Bytes &in, Bytes &out, size_t max_reply);
// A direct callback must only validate and copy from the borrowed reply.
// Never re-enter a worker, wait for the device or retain this memory.
struct Buffer { const void *data; size_t size; };
using Receive = bool (*)(void *, const uint8_t *, size_t);
bool transfer(void *ctx, uint32_t op, Buffer metadata, Buffer payload,
              void *out, Receive receive, size_t max_reply);
bool transfer(void *ctx, uint32_t op, Buffer metadata, Buffer payload, Bytes &out, size_t max_reply);
bool with_report(void *ctx, uint32_t op, Buffer metadata, Buffer payload, Bytes &out, size_t max_reply);
// Cached samples never call into the worker. Recheck their activation
// without blocking on a concurrent request before they can be consumed.
extern "C" bool streaming_external_active(const void *channel);
extern "C" bool streaming_draw_authorized(const void *channel);
extern "C" int streaming_draw_share(const void *channel, const uint8_t *packet, uintptr_t input, uintptr_t output);

bool draw_table(StreamingDrawPlanV1 &table, uint64_t callbacks, uint32_t capabilities);
bool draw_open(Host &h, const StreamingDrawOpenV1 &info);
void draw_close(Host &h);
uint64_t draw_callbacks(const StreamingMediaV1 *api);
bool draw_open(Worker &w, StreamingDrawOpenV1 &info);
void draw_close(Worker &w);
bool draw_reset(Worker &w);
struct PixelSurface;
bool draw_call(Worker &w, uint32_t op, Reader &in, Bytes &out, const PixelSurface &output);

int32_t submit_data(void *ctx, const StreamingDataViewV1 *view);
bool audio_table(StreamingAudioOutputMetricsV2 &table, uint64_t callbacks);
bool audio_open(Host &h, const StreamingOpenV1 &info);
void audio_close(Host &h);
void audio_reset(Host &h);
uint64_t audio_callbacks(const StreamingMediaV1 *api);
bool audio_open(Worker &w, StreamingOpenV1 &info);
void audio_close(Worker &w);
bool audio_reset(Worker &w);
bool audio_call(Worker &w, uint32_t op, Reader &in, Bytes &out);

bool input_table(StreamingMediaV1 *table, uint64_t callbacks);
bool input_open(Host &h, const StreamingOpenV1 &info);
void input_close(Host &h);
uint64_t input_callbacks(const StreamingMediaV1 *api);
bool input_open(Worker &w, StreamingOpenV1 &info);
void input_close(Worker &w);
bool input_reset(Worker &w);
bool input_call(Worker &w, uint32_t op, Reader &in, Bytes &out);

} // namespace external
