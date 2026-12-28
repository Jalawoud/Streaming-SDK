// Only this file and the host-side role adapters live in the player.
// No package code or symbol resolution takes place in this process.
#include "media_wire.h"
#include <memory>
#include <variant>

namespace external {
extern "C" bool streaming_external_exchange(const void *channel, const uint8_t *data,
                                     size_t len, size_t max_reply, void *output,
                                     bool (*receive)(void *, const uint8_t *, size_t));

static bool receive(void *dest, const uint8_t *data, size_t size) try {
  static_cast<Bytes *>(dest)->assign(data, data + size);
  return true;
} catch (...) {
  return false;
}

bool call(void *ctx, uint32_t op, const Bytes &in, Bytes &out, size_t max_reply) try {
  auto &h = *static_cast<Host *>(ctx);
  if (in.size() > LIMIT || max_reply > LIMIT) return false;
  thread_local Bytes wire;
  wire.clear();
  wire.reserve(8 + in.size());
  append(wire, h.instance);
  append(wire, op);
  append(wire, in.data(), in.size());
  return streaming_external_exchange(h.channel, wire.data(), wire.size(), max_reply, &out, receive);
} catch (...) {
  return false;
}

namespace {
using Table = std::variant<StreamingMediaV1, StreamingDrawMediaV1, StreamingAudioOutputExV2,
                           StreamingMapperV1, StreamingPadSourceExV2, StreamingSessionHooksExV1>;
struct Broker {
  Host host;
  std::string id;
  Table table;
  ~Broker() {
    Bytes ignored;
    if (host.channel) call(&host, Release, {}, ignored, 0);
  }
};

struct PlaneBuffer {
  uint8_t *data;
  size_t size;
};

// An empty successful response means the provider observed the frame
// without modifying it. Only full, host-sized replacements can change it.
bool replace(void *dest, const uint8_t *data, size_t size) {
  const auto &pixels = *static_cast<PlaneBuffer *>(dest);
  if (!size) return true;
  if (size != pixels.size) return false;
  memcpy(pixels.data, data, size);
  return true;
}

int32_t filter(void *ctx, uint8_t *pixels, size_t size, const StreamingFrameMeta *meta) try {
  static_assert(sizeof(StreamingFrameMeta) == 56);
  if (!pixels || !size || !meta || size > LIMIT - sizeof(*meta)) return -1;
  const auto &host = *static_cast<Host *>(ctx);
  thread_local Bytes wire;
  wire.clear();
  wire.reserve(8 + sizeof(*meta) + size);
  append(wire, host.instance);
  append(wire, uint32_t(Filter));
  append(wire, *meta);
  append(wire, pixels, size);
  PlaneBuffer dest{pixels, size};
  return streaming_external_exchange(host.channel, wire.data(), wire.size(), size, &dest, replace) ? 0 : -1;
} catch (...) {
  return -1;
}

void reset(void *ctx) {
  auto &h = *static_cast<Host *>(ctx);
  Bytes ignored;
  call(&h, Reset, {}, ignored, 0);
  if (h.contract == "audio-output/1") audio_reset(h);
}

void close_role(void *ctx) {
  auto &h = *static_cast<Host *>(ctx);
  if (h.contract == "audio-output/1") audio_close(h);
  else if (h.contract == "video-draw/1") draw_close(h);
  else if (is_input(h.contract)) input_close(h);
  Bytes ignored;
  call(&h, Close, {}, ignored, 0);
}

StreamingMediaV1 *table_for(Broker &b) {
  const auto &role = b.host.contract;
  if (role == "video-filter/1") return &std::get<StreamingMediaV1>(b.table);
  if (role == "video-draw/1") return &b.table.emplace<StreamingDrawMediaV1>().base;
  if (role == "audio-output/1") return &b.table.emplace<StreamingAudioOutputExV2>().output.base;
  if (role == "controller-source/1") return &b.table.emplace<StreamingPadSourceExV2>().source.controller.base;
  if (role == "desktop-input/1") return &b.table.emplace<StreamingMapperV1>().base;
  if (role == "session-hooks/1") return &b.table.emplace<StreamingSessionHooksExV1>().hooks.base;
  return nullptr;
}

bool build(Broker &b, StreamingMediaV1 *api) {
  const auto &h = b.host;
  api->version = STREAMING_MEDIA_ABI;
  api->size = sizeof(*api);
  api->id = b.id.c_str();
  api->contract = h.contract.c_str();
  api->capabilities = h.capabilities;
  // Open requires a host-held channel. A bare table has no authority.
  api->open = [](const StreamingOpenV1 *) -> void * { return nullptr; };
  api->close = close_role;
  api->reset = reset;
  if (!h.callbacks || (h.capabilities & STREAMING_LOCAL_FEEDBACK_SOURCE)) return false;
  if (h.contract == "video-filter/1") {
    api->filter = filter;
    return h.capabilities == 0 && h.callbacks == 1;
  }
  if (h.contract == "video-draw/1")
    return !(h.capabilities & ~(STREAMING_DRAW_PICTURE | STREAMING_DRAW_PREVIOUS)) &&
           draw_table(std::get<StreamingDrawMediaV1>(b.table), h.callbacks);
  if (h.contract == "audio-output/1")
    return audio_table(std::get<StreamingAudioOutputExV2>(b.table), h.callbacks);
  return is_input(h.contract) && input_table(api, h.callbacks);
}
} // namespace

extern "C" void *streaming_external_media(void *channel, uint32_t instance, const char *id,
                                   const char *contract, const StreamingMediaV1 **table) try {
  auto broker = std::make_unique<Broker>();
  auto &h = broker->host;
  h.channel = channel;
  h.instance = instance;
  h.contract = contract;
  broker->id = id;
  auto *api = table_for(*broker);
  Bytes in, out;
  if (!api || !put_string(in, id) || !put_string(in, contract) ||
      !call(&h, Inspect, in, out, sizeof(h.capabilities) + sizeof(h.callbacks))) return nullptr;
  Reader reply(out);
  if (!reply.read(h.capabilities) || !reply.read(h.callbacks) || reply.left() ||
      !build(*broker, api)) return nullptr;
  *table = api;
  return broker.release();
} catch (...) {
  return nullptr;
}

extern "C" void streaming_external_release(void *broker) {
  delete static_cast<Broker *>(broker);
}

extern "C" void *streaming_external_open(void *broker, const StreamingOpenV1 *info) try {
  auto &h = static_cast<Broker *>(broker)->host;
  if (!info || info->size < sizeof(*info) || info->window) return nullptr;
  Bytes in, out;
  // Select scalar fields explicitly. The window, device, stream and API
  // addresses belong to the viewer alone.
  append(in, info->flags);
  append(in, info->width);
  append(in, info->height);
  append(in, info->fps);
  append(in, info->format);
  append(in, info->channels);
  append(in, info->rate);
  for (auto p = info->settings; p && p->key; ++p) {
    if (!put_string(in, p->key) || !put_string(in, p->value)) return nullptr;
  }
  if (!call(&h, Open, in, out, 0)) return nullptr;
  bool ok = true;
  if (h.contract == "video-draw/1") {
    if (info->size < sizeof(StreamingDrawOpenV1)) return nullptr;
    auto &draw = *reinterpret_cast<const StreamingDrawOpenV1 *>(info);
    h.device = draw.device;
    h.backend = draw.backend;
    ok = draw_open(h, draw);
  } else if (h.contract == "audio-output/1") {
    ok = audio_open(h, *info);
  } else if (is_input(h.contract)) {
    ok = input_open(h, *info);
  }
  if (!ok) {
    call(&h, Close, {}, out, 0);
    return nullptr;
  }
  return &h;
} catch (...) {
  return nullptr;
}
} // namespace external
