#pragma once
#include "media_wire.h"
#include "draw_wire.h"
#include "platform.h"

namespace external::chain {
// A wrapper sees local, role-specific tables and opaque local contexts only.
// It cannot invoke lifecycle callbacks, acquire another device or change the
// supported role. The host checks the selected neighbor again on every call.
struct Neighbor {
  std::string id, version;
  StreamingDrawMediaV1 table{};
  uint32_t index = 0;
};

struct Chain {
  std::vector<Neighbor> neighbors;
  std::vector<StreamingSupportedV1> list;
  bool bind(void *library, const std::string &contract, Reader &in);
};

struct Scope {
  const Chain &links;
  uint32_t instance, op;
  const StreamingFrameMeta *frame;
  size_t bytes;
  const StreamingDrawFrameV1 *draw = nullptr;
  uint32_t format = 0;
  static inline thread_local Scope *active = nullptr;
  Scope(const Chain &c, uint32_t instance, uint32_t op, const StreamingFrameMeta *f, size_t n)
      : links(c), instance(instance), op(op), frame(f), bytes(n) { active = this; }
  ~Scope() { active = nullptr; }

  int32_t invoke(void *ctx, const uint8_t *input, size_t count,
                 uint8_t *output, size_t expected, int32_t changed) {
    const auto *peer = static_cast<const Neighbor *>(ctx);
    if (!peer || peer->index >= links.neighbors.size() || &links.neighbors[peer->index] != peer ||
        count > LIMIT || expected > LIMIT) return -1;
    const uint32_t size = uint32_t(count) + 13;
    const uint8_t request = 4;
    uint32_t length, target, operation;
    uint8_t response;
    int32_t code;
    if (!write_all(&size, 4) || !write_all(&instance, 4) || !write_all(&op, 4) ||
        !write_all(&request, 1) || !write_all(&peer->index, 4) || !write_all(input, count) ||
        !read_exact(&length, 4) || length < 13 || !read_exact(&target, 4) ||
        !read_exact(&operation, 4) || !read_exact(&response, 1) ||
        target != instance || operation != op || response != 5 || !read_exact(&code, 4) ||
        length != 13 + (code == changed ? expected : 0)) return -1;
    return code == changed && !read_exact(output, expected) ? -1 : code;
  }
};

inline int32_t filter(void *ctx, uint8_t *pixels, size_t bytes, const StreamingFrameMeta *meta) {
  auto *scope = Scope::active;
  if (!scope || scope->op != Filter || bytes != scope->bytes || !pixels || !meta ||
      memcmp(meta, scope->frame, sizeof(*meta))) return -1;
  return scope->invoke(ctx, pixels, bytes, pixels, bytes, 0);
}

int32_t effect(void *ctx, const StreamingDrawFrameV1 *frame);
inline void viewport(void *ctx, StreamingViewportV1 *area) {
  auto *scope = Scope::active;
  if (!area) return;
  if (!scope || scope->op != drawing::GetViewport ||
      scope->invoke(ctx, nullptr, 0, reinterpret_cast<uint8_t *>(area), sizeof(*area), 1) != 1)
    *area = {};
}

inline bool Chain::bind(void *library, const std::string &contract, Reader &in) {
  if (!list.empty()) return false;
  auto support = reinterpret_cast<StreamingSupportV1>(symbol(library, "streaming_support_v1"));
  uint32_t count;
  if (!in.read(count) || !count || count > 8) return false;
  list.resize(count);
  neighbors.resize(count);
  for (uint32_t i = 0; i < count; ++i) {
    auto &peer = neighbors[i];
    peer.index = i;
    auto &base = peer.table.base;
    base.version = STREAMING_MEDIA_ABI;
    base.size = sizeof(base);
    if (!get_string(in, peer.id) || !get_string(in, peer.version)) return false;
    base.id = peer.id.c_str();
    base.contract = contract.c_str();
    if (contract == "video-filter/1") base.filter = filter;
#ifndef STREAMING_MEDIA_HEADLESS
    else if (contract == "video-draw/1") {
      uint32_t allowed;
      if (!in.read(allowed) || !in.read(base.capabilities)) return false;
      base.size = sizeof(peer.table);
      if (allowed & drawing::Effect) peer.table.effect = effect;
      if (allowed & drawing::Viewport) peer.table.viewport = viewport;
    }
#endif
    else if (contract != "desktop-input/1") return false;
    list[i] = {sizeof(StreamingSupportedV1), base.id, base.contract,
               peer.version.empty() ? nullptr : peer.version.c_str(), &base, &peer};
  }
  if (in.left()) return false;
  if (!support) return contract == "desktop-input/1";
  return !support(contract.c_str(), list.data(), count);
}
} // namespace external::chain
