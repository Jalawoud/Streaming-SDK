#pragma once
#include "media_wire.h"
#include "draw_wire.h"

namespace external::chain {
using Receive = bool (*)(void *, const uint8_t *, size_t);
using Next = size_t (*)(void *, uint8_t *, size_t, size_t);
extern "C" bool streaming_external_wrapped(const void *, const uint8_t *, size_t, const void *, size_t, size_t,
                                            void *, Receive, void *, Next);

struct Scope {
  const Host &role;
  const StreamingFrameMeta &meta;
  size_t bytes;
  bool used[8]{};
  const StreamingSupportedV1 *take(Reader &in) {
    uint32_t index;
    if (!in.read(index) || index >= role.next.size() || index >= 8 || used[index]) return nullptr;
    used[index] = true;
    return &role.next[index];
  }
};

// Preserve the host's frame identity. A wrapper can transform the pixel
// contents before continuing but cannot select a different frame or size.
inline size_t filter(void *ctx, uint8_t *out, size_t size, size_t cap) try {
  auto &scope = *static_cast<Scope *>(ctx);
  if (size > cap) return 0;
  Reader in(out, size);
  const auto *link = scope.take(in);
  if (!link || in.left() != scope.bytes || cap < sizeof(int32_t) + scope.bytes) return 0;
  const auto *api = static_cast<const StreamingMediaV1 *>(link->table);
  if (!api->filter) return 0;
  // The consumed neighbor index and the returned status are both 32 bits.
  // The validated wrapper picture is already at the exact output offset.
  auto *pixels = out + sizeof(int32_t);
  const int32_t status = api->filter(link->context, pixels, scope.bytes, &scope.meta);
  memcpy(out, &status, sizeof(status));
  return sizeof(status) + (status == 0 ? scope.bytes : 0);
} catch (...) {
  return 0;
}

struct DrawScope {
  const Host &role;
  const Bytes &input;
  uint32_t op;
  size_t limit;
  bool used[8]{};
};

// Pass the same approved picture bundle or viewport to the next worker.
// Never ask the viewer to read a worker-selected texture. The result goes
// to the wrapper's own private target, not to the application's window.
inline size_t draw(void *ctx, uint8_t *out, size_t size, size_t cap) try {
  auto &s = *static_cast<DrawScope *>(ctx);
  if (size > cap || cap < sizeof(int32_t)) return 0;
  Reader in(out, size);
  uint32_t index;
  if (!in.read(index) || index >= s.role.next.size() || index >= 8 || s.used[index] || in.left())
    return 0;
  s.used[index] = true;
  const bool effect = s.op == drawing::PaintEffect;
  if (!(s.role.draw_links[index] & (effect ? drawing::Effect : drawing::Viewport))) return 0;
  const auto &link = s.role.next[index];
  int32_t result = -1;
  Bytes reply;
  if (!call(link.context, s.op, s.input, reply, s.limit)) {
    memcpy(out, &result, sizeof(result));
    return sizeof(result);
  }
  if (effect) {
    if (reply.size() < sizeof(result) || reply.size() > cap || !Reader(reply).read(result) ||
        reply.size() != (result == 1 ? s.limit : sizeof(result))) return 0;
    memcpy(out, reply.data(), reply.size());
    return reply.size();
  }
  if (reply.size() != sizeof(StreamingViewportV1) || cap < sizeof(result) + reply.size()) return 0;
  result = 1;
  memcpy(out, &result, sizeof(result));
  memcpy(out + sizeof(result), reply.data(), reply.size());
  return sizeof(result) + reply.size();
} catch (...) {
  return 0;
}
} // namespace external::chain
