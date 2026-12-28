#pragma once

#include "draw_provider.h"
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
  void *device = nullptr;
  void *extra = nullptr;
};

struct Worker {
  const StreamingMediaV1 *api = nullptr;
  void *context = nullptr;
  void *extra = nullptr;
};

// Operations 0..9 are reserved for lifecycle and base callbacks. Each
// contract assigns its own operation numbers from 10 upwards. Calls on
// one library are serialized, including those from other threads.
bool call(void *ctx, uint32_t op, const Bytes &in, Bytes &out, size_t max_reply);

bool draw_table(StreamingDrawMediaV1 &table, uint64_t callbacks);
bool draw_open(Host &h, const StreamingDrawOpenV1 &info);
void draw_close(Host &h);
uint64_t draw_callbacks(const StreamingMediaV1 *api);
bool draw_open(Worker &w, StreamingDrawOpenV1 &info);
void draw_close(Worker &w);
bool draw_reset(Worker &w);
bool draw_call(Worker &w, uint32_t op, Reader &in, Bytes &out);

bool audio_table(StreamingAudioOutputExV2 &table, uint64_t callbacks);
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
