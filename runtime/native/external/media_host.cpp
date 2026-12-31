// Only this file and the host-side role adapters live in the player.
// No package code or symbol resolution takes place in this process.
#include "media_wire.h"
#include "draw_wire.h"
#include "apis_wire.h"
#include "chain_host.h"
#include "video_wire.h"
#include "planes.h"
#include "pixel_surface.h"
#include "stream_wire.h"
#include "audio.h"
#include <memory>
#include <variant>

namespace external {
#ifdef _WIN32
// Trusted player only. Never open, switch or grant access to a different
// window station, and never retry a failed worker under another authority.
extern "C" bool streaming_media_headless() {
  USEROBJECTFLAGS flags{};
  const auto station = GetProcessWindowStation();
  return station && GetUserObjectInformationW(station, UOI_FLAGS, &flags, sizeof(flags), nullptr) &&
         !(flags.dwFlags & WSF_VISIBLE);
}
#endif
extern "C" bool streaming_external_exchange(const void *channel, const uint8_t *data,
                                     size_t len, const void *payload, size_t bytes,
                                     size_t max_reply, void *output,
                                     bool (*receive)(void *, const uint8_t *, size_t));

extern "C" int streaming_pixel_share(const void *, const uint8_t *, uintptr_t);

int offer_pixels(Host &h, PixelSurface &surface, size_t size) {
  const bool layer = h.contract == "video-draw/1";
  if (!size || size > LIMIT || surface.data ||
      (layer ? !(h.callbacks & drawing::Layer) || size != layer_buffer_size(size) : h.contract != "video-filter/1"))
    return 0;
  const uint32_t req[] = {h.instance, layer ? MapLayer : MapFilter, uint32_t(size)};
  const auto *header = reinterpret_cast<const uint8_t *>(req);
  int result = 0;
#ifdef _WIN32
  HANDLE section = CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr, PAGE_READWRITE, 0, DWORD(size), nullptr);
  if (!section) return 0;
  HANDLE peer = nullptr;
  if (surface.map(uintptr_t(section), size, !layer) &&
      DuplicateHandle(GetCurrentProcess(), section, GetCurrentProcess(), &peer,
                      layer ? FILE_MAP_WRITE : FILE_MAP_READ, FALSE, 0)) {
    result = streaming_pixel_share(h.channel, header, uintptr_t(peer));
    CloseHandle(peer);
  }
  CloseHandle(section);
#elif defined(__linux__) && defined(F_SEAL_FUTURE_WRITE) && defined(MFD_NOEXEC_SEAL)
  const int fd = memfd_create(layer ? "layer-output" : "filter-input",
                              MFD_CLOEXEC | MFD_ALLOW_SEALING | MFD_NOEXEC_SEAL);
  if (fd < 0) return 0;
  // Seal the size and keep the file non-executable. Only a layer can
  // be shared writable. Seal the filter after mapping the host writer.
  const int seals = F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL | (layer ? 0 : F_SEAL_FUTURE_WRITE);
  if (!ftruncate(fd, off_t(size)) && surface.map(uintptr_t(fd), size, !layer) &&
      !fcntl(fd, F_ADD_SEALS, seals))
    result = streaming_pixel_share(h.channel, header, uintptr_t(fd));
  ::close(fd);
#endif
  if (result != 1) surface.clear();
  return result;
}

static bool receive(void *dest, const uint8_t *data, size_t size) try {
  static_cast<Bytes *>(dest)->assign(data, data + size);
  return true;
} catch (...) {
  return false;
}

bool transfer(void *ctx, uint32_t op, Buffer metadata, Buffer payload,
              void *output, Receive copy, size_t max_reply) try {
  const auto &h = *static_cast<Host *>(ctx);
  if (metadata.size > LIMIT || payload.size > LIMIT - metadata.size || max_reply > LIMIT)
    return false;
  thread_local Bytes wire;
  wire.clear();
  wire.reserve(8 + metadata.size);
  append(wire, h.instance);
  append(wire, op);
  append(wire, metadata.data, metadata.size);
  return streaming_external_exchange(h.channel, wire.data(), wire.size(), payload.data,
                                     payload.size, max_reply, output, copy);
} catch (...) {
  return false;
}

bool transfer(void *ctx, uint32_t op, Buffer metadata, Buffer payload, Bytes &out, size_t max_reply) {
  return transfer(ctx, op, metadata, payload, &out, receive, max_reply);
}

extern "C" uint64_t streaming_external_sample_clock();

// Only the decoded playback consumer requests a report on every accepted
// audio block. Do not consume a clock or pulse early on a protocol sink.
extern "C" void streaming_external_audio_reports(void *ctx) {
  auto &h = *static_cast<Host *>(ctx);
  if (h.contract == "audio-output/1" && ((h.callbacks & audio::Position) ||
      (h.capabilities & STREAMING_LOCAL_FEEDBACK_SOURCE))) h.audio_reports = true;
}

bool with_report(void *ctx, uint32_t op, Buffer metadata, Buffer payload, Bytes &out, size_t max_reply) {
  auto &h = *static_cast<Host *>(ctx);
  h.report = {};
  const uint64_t now = streaming_external_sample_clock();
  const bool clock = h.contract == "audio-output/1" && (h.callbacks & audio::Position);
  const bool pulse = h.capabilities & STREAMING_LOCAL_FEEDBACK_SOURCE;
  const size_t extra = (clock ? sizeof(h.report.clock) : 0) + (pulse ? sizeof(h.report.pulse) : 0);
  if (!now || !extra) return transfer(ctx, op, metadata, payload, out, max_reply);
  Bytes prefix;
  prefix.reserve(12 + metadata.size);
  append(prefix, op);
  append(prefix, now);
  append(prefix, metadata.data, metadata.size);
  if (!transfer(ctx, WithReport, {prefix.data(), prefix.size()}, payload, out, max_reply + extra) ||
      out.size() < extra + sizeof(int32_t)) return false;
  // An audio callback can run after the submitter samples "now" but
  // before the worker snapshots the clock. Bound that snapshot by the
  // trusted reply time. Feedback expiry still uses the original request.
  if (clock) h.report.clock_received = streaming_external_sample_clock();
  Reader samples(out.data() + out.size() - extra, extra);
  if ((clock && !samples.read(h.report.clock)) || (pulse && !samples.read(h.report.pulse)))
    return false;
  out.resize(out.size() - extra);
  h.report.sampled = now;
  h.report.clock_ready = clock;
  h.report.pulse_ready = pulse;
  return true;
}

bool call(void *ctx, uint32_t op, const Bytes &in, Bytes &out, size_t max_reply) try {
  auto &h = *static_cast<Host *>(ctx);
  if (in.size() > LIMIT || max_reply > LIMIT) return false;
  const bool wrapped = h.contract == "video-draw/1" && !h.next.empty() &&
      (op == drawing::PaintEffect || op == drawing::GetViewport);
  if (!wrapped) return transfer(ctx, op, {}, {in.data(), in.size()}, out, max_reply);
  const uint32_t header[] = {h.instance, op};
  chain::DrawScope scope{h, in, op, max_reply};
  return chain::streaming_external_wrapped(h.channel, reinterpret_cast<const uint8_t *>(header),
                                          sizeof(header), in.data(), in.size(), max_reply,
                                          &out, receive, &scope, chain::draw);
} catch (...) {
  return false;
}

namespace {
using Table = std::variant<StreamingMediaV1, StreamingDecodePolicyV1, StreamingDrawPlanV1, StreamingAudioOutputMetricsV2,
                           StreamingMapperV1, StreamingPadSourceExV2, StreamingPadSnapshotSourceV1, StreamingSessionHooksExV1,
                           StreamingDataOutputV1, StreamingVideoLayerV2,
                           StreamingSourceMediaV1, StreamingRepairMediaV1,
                           StreamingConnectedHostV1, StreamingConnectedSessionV1>;
struct Broker {
  Host host;
  Bytes prepared;
  bool live = false, published = false;
  uint32_t fields = 0;
  bool wraps_filter = false;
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

bool replace(void *dest, const uint8_t *data, size_t size) {
  const auto &pixels = *static_cast<PlaneBuffer *>(dest);
  return planes::apply(pixels.data, pixels.size, data, size);
}

int32_t filter(void *ctx, uint8_t *pixels, size_t size, const StreamingFrameMeta *meta) try {
  static_assert(sizeof(StreamingFrameMeta) == 56);
  if (!pixels || !size || !meta || size > LIMIT - sizeof(*meta)) return -1;
  auto &host = *static_cast<Host *>(ctx);
  PlaneBuffer dest{pixels, size};
  if (host.next.empty()) {
    const int ready = video::stage_filter(host, pixels, size);
    if (ready < 0) return -1;
    return transfer(ctx, ready ? MappedFilter : Filter, {meta, sizeof(*meta)},
                    ready ? Buffer{} : Buffer{pixels, size}, &dest, replace, size) ? 0 : -1;
  }
  // A nested invocation owns a separate header on its own stack. The
  // receiver changes these pixels only after transport finishes borrowing.
  const uint32_t prefix[] = {host.instance, uint32_t(Filter)};
  uint8_t header[sizeof(prefix) + sizeof(*meta)];
  memcpy(header, prefix, sizeof(prefix));
  memcpy(header + sizeof(prefix), meta, sizeof(*meta));
  chain::Scope scope{host, *meta, size};
  return chain::streaming_external_wrapped(host.channel, header, sizeof(header), pixels, size, size,
                                          &dest, replace, &scope, chain::filter) ? 0 : -1;
} catch (...) {
  return -1;
}

void reset(void *ctx) {
  auto &h = *static_cast<Host *>(ctx);
  h.report = {};
  Bytes ignored;
  call(&h, Reset, {}, ignored, 0);
  if (h.contract == "audio-output/1") audio_reset(h);
  else if (video::handles(h.contract)) video::reset(h);
}

void close_role(void *ctx) {
  auto &h = *static_cast<Host *>(ctx);
  h.report = {};
  h.audio_reports = false;
  if (h.contract == "audio-output/1") audio_close(h);
  else if (video::handles(h.contract)) video::close(h);
  else if (h.contract == "video-draw/1") draw_close(h);
  else if (is_input(h.contract)) input_close(h);
  Bytes ignored;
  call(&h, Close, {}, ignored, 0);
}

StreamingMediaV1 *table_for(Broker &b) {
  const auto &role = b.host.contract;
  if (role == "host-provider/1") return &b.table.emplace<StreamingConnectedHostV1>().host.base;
  if (role == "session-provider/1") return &b.table.emplace<StreamingConnectedSessionV1>().session.base;
  if (role == "video-filter/1") return &b.table.emplace<StreamingVideoLayerV2>().base;
  if (role == "video-source/1") return &b.table.emplace<StreamingSourceMediaV1>().base;
  if (role == "video-repair/1") return &b.table.emplace<StreamingRepairMediaV1>().base;
  if (role == "video-decode/1") return &b.table.emplace<StreamingDecodePolicyV1>().base;
  if (role == "video-render/1") return &std::get<StreamingMediaV1>(b.table);
  if (role == "video-draw/1") return &b.table.emplace<StreamingDrawPlanV1>().draw.base;
  if (role == "data-output/1") return &b.table.emplace<StreamingDataOutputV1>().base;
  if (role == "audio-output/1") return &b.table.emplace<StreamingAudioOutputMetricsV2>().output.output.base;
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
  if (stream::handles(h.contract)) return stream::table(api, h.callbacks);
  if (!h.callbacks || ((h.capabilities & STREAMING_LOCAL_FEEDBACK_SOURCE) &&
      h.contract != "audio-output/1" && h.contract != "desktop-input/1")) return false;
  if (h.contract == "data-output/1") {
    if (h.capabilities != STREAMING_DATA_VIEW || h.callbacks != audio::View) return false;
    auto &t = std::get<StreamingDataOutputV1>(b.table);
    t.base.size = sizeof(t);
    t.submit = submit_data;
    return true;
  }
  if (video::handles(h.contract)) {
    if (h.contract == "video-filter/1") api->filter = filter;
    return video::table(api, h.callbacks);
  }
  if (h.contract == "video-draw/1")
    return draw_table(std::get<StreamingDrawPlanV1>(b.table), h.callbacks, h.capabilities);
  if (h.contract == "audio-output/1")
    return audio_table(std::get<StreamingAudioOutputMetricsV2>(b.table), h.callbacks);
  return is_input(h.contract) && input_table(api, h.callbacks);
}
} // namespace

#ifdef __APPLE__
extern "C" const void *streaming_apple_filter_channel(void *ctx, decltype(&filter) run) {
  if (!ctx || run != filter) return nullptr;
  auto &host = *static_cast<Host *>(ctx);
  if (host.contract != "video-filter/1" || !host.next.empty() || host.capabilities ||
      !streaming_draw_authorized(host.channel))
    return nullptr;
  return host.channel;
}
#endif

// This is a host function, never an address supplied by the plugin. Only
// an accepted audio block or a focused desktop poll can request a pulse.
// The client still owns focus, age, conflicts, device selection and stops.
extern "C" int32_t streaming_external_feedback(void *ctx, uint64_t now,
                                               StreamingLocalFeedbackV1 *pulse) try {
  if (!ctx || !pulse || !(static_cast<Host *>(ctx)->capabilities & STREAMING_LOCAL_FEEDBACK_SOURCE))
    return 0;
  auto &h = *static_cast<Host *>(ctx);
  StreamingLocalFeedbackV1 v{};
  if (h.report.pulse_ready) {
    h.report.pulse_ready = false;
    if (!streaming_external_active(h.channel) || now < h.report.sampled ||
        now - h.report.sampled > 250000) return 0;
    v = h.report.pulse;
  } else {
    Bytes out;
    if (!transfer(ctx, LocalFeedback, {}, {&now, sizeof(now)}, out, sizeof(v)) ||
        out.size() != sizeof(v) || !Reader(out).read(v)) return 0;
  }
  if (!v.duration_ms || v.duration_ms > 250) return 0;
  *pulse = v;
  return 1;
} catch (...) {
  return 0;
}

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
  if (!reply.read(h.capabilities) || !reply.read(h.callbacks) || reply.left()) return nullptr;
  if (h.contract == "video-draw/1" || h.contract == "video-filter/1") {
    broker->published = h.callbacks & PublishesSettings;
    if (broker->published && (h.contract != "video-draw/1" || !(h.callbacks & drawing::Effect) ||
                              (h.callbacks & AppliesSettings))) return nullptr;
    broker->live = broker->published || (h.callbacks & AppliesSettings);
    h.callbacks &= ~(AppliesSettings | PublishesSettings);
  }
  if (h.contract == "video-filter/1") {
    broker->wraps_filter = (h.callbacks & WrapsFilter) != 0;
    h.callbacks &= ~WrapsFilter;
  }
  if (h.contract == "controller-source/1" && h.capabilities == STREAMING_PAD_SNAPSHOT)
    api = &broker->table.emplace<StreamingPadSnapshotSourceV1>().base;
  if (!build(*broker, api)) return nullptr;
  *table = api;
  return broker.release();
} catch (...) {
  return nullptr;
}

extern "C" bool streaming_external_has_settings(void *broker) {
  return static_cast<Broker *>(broker)->live;
}

extern "C" bool streaming_external_publishes_settings(void *broker) {
  return static_cast<Broker *>(broker)->published;
}

extern "C" uint32_t streaming_external_published_keys(void *broker) {
  return static_cast<Broker *>(broker)->fields;
}

extern "C" void streaming_external_release(void *broker) {
  delete static_cast<Broker *>(broker);
}

extern "C" int32_t streaming_external_support(void *broker, const StreamingSupportedV1 *next,
                                              uint32_t count) try {
  if (!broker || !next || !count || count > 8) return -1;
  auto &h = static_cast<Broker *>(broker)->host;
  // Only the broker can signal an independent transform. A wrapper
  // rejecting its continuation still fails activation.
  if (h.contract == "video-filter/1" && !static_cast<Broker *>(broker)->wraps_filter) return 1;
  if (!h.next.empty() || (h.contract != "video-filter/1" && h.contract != "desktop-input/1" &&
                          h.contract != "video-draw/1"))
    return -1;
  Bytes request, reply;
  append(request, count);
  for (uint32_t i = 0; i < count; ++i) {
    const auto &entry = next[i];
    const auto *api = static_cast<const StreamingMediaV1 *>(entry.table);
    if (entry.size != sizeof(entry) || !entry.context || !api || !entry.contract ||
        entry.contract != h.contract || !put_string(request, entry.id) ||
        !put_string(request, entry.version ? entry.version : "")) return -1;
    if (api->close == close_role && static_cast<Host *>(entry.context)->channel == h.channel)
      return -1; // no recursive borrowing of one dispatcher
    if (h.contract == "video-filter/1" && !api->filter) return -1;
    if (h.contract == "video-draw/1") {
      // The selected peer must have its own isolated dispatcher. No linked
      // owner callback or application GL/D3D object is lent to a wrapper.
      if (api->close != close_role || h.capabilities & STREAMING_DRAW_PLAN ||
          api->capabilities & STREAMING_DRAW_PLAN) return -1;
      const auto &peer = *static_cast<Host *>(entry.context);
      const uint32_t claims = h.claims & peer.claims;
      auto &allowed = h.draw_links[i];
      if ((claims & 1) && (peer.callbacks & drawing::Effect)) {
        // Match history grants so a second worker cannot see an extra image.
        if ((h.capabilities ^ peer.capabilities) & STREAMING_DRAW_PREVIOUS) return -1;
        allowed |= drawing::Effect;
      }
      if ((claims & 6) && (peer.callbacks & drawing::Viewport)) allowed |= drawing::Viewport;
      if (!allowed) return -1;
      append(request, allowed);
      append(request, peer.capabilities);
    }
  }
  if (!call(&h, Support, request, reply, 0)) return -1;
  h.next.assign(next, next + count);
  return 0;
} catch (...) {
  return -1;
}

extern "C" uint64_t ml_frame_clock();
extern "C" bool streaming_external_bind(void *broker, const uint8_t *bindings, size_t len) try {
  if (!broker || !bindings || len < 12 || len > (1u << 20)) return false;
  auto &h = static_cast<Broker *>(broker)->host;
  memcpy(&h.claims, bindings, sizeof(h.claims));
  bindings += sizeof(h.claims);
  len -= sizeof(h.claims);
  Bytes in, reply;
  append(in, apis::sample_origin(ml_frame_clock));
  append(in, bindings, len);
  return call(&h, Bind, in, reply, 0);
} catch (...) {
  return false;
}

// Negotiate a paired effect on the worker's own canvas before the
// decoder chooses its memory path. Release closes an unused preparation.
static void *open_role(Broker &b, const StreamingOpenV1 *info, bool prepare) {
  auto &h = b.host;
  const bool renderer = h.contract == "video-render/1";
  const bool target = renderer && (h.capabilities & STREAMING_RENDER_RGBA);
  if (!info || info->size < sizeof(*info) || (bool(info->window) != (renderer && !target)) ||
      (renderer && target != bool(info->flags & STREAMING_RENDER_RGBA))) return nullptr;
  Bytes in, out;
  // Select scalar fields explicitly. The window, device, stream and API
  // addresses belong to the viewer alone.
  uint32_t flags = info->flags;
#ifdef _WIN32
  if (h.contract == "video-draw/1") {
    flags &= ~STREAMING_DRAW_ACCELERATED;
    if (h.capabilities != STREAMING_DRAW_PLAN && streaming_draw_authorized(h.channel))
      flags |= STREAMING_DRAW_ACCELERATED;
  }
#endif
  append(in, flags);
  append(in, info->width);
  append(in, info->height);
  append(in, info->fps);
  append(in, info->format);
  append(in, info->channels);
  append(in, info->rate);
  if (h.contract == "video-repair/1") {
    if (info->size < sizeof(StreamingRepairOpenV1)) return nullptr;
    append(in, reinterpret_cast<const StreamingRepairOpenV1 *>(info)->interval_tolerance_us);
  }
  if ((h.contract == "video-draw/1" && h.capabilities != STREAMING_DRAW_PLAN) ||
      (h.contract == "video-source/1" && info->size >= sizeof(StreamingDrawOpenV1))) {
    if (info->size < sizeof(StreamingDrawOpenV1)) return nullptr;
    const auto &draw = *reinterpret_cast<const StreamingDrawOpenV1 *>(info);
    const auto backend = draw.backend;
    if (backend == STREAMING_DRAW_PIXELS) {
      if (h.contract != "video-source/1" || draw.device) return nullptr;
      append(in, SourcePixels);
    }
#ifndef _WIN32
    if (backend == STREAMING_DRAW_GL21) append(in, DrawGL21);
    if (backend == STREAMING_DRAW_GLES) append(in, DrawGLES);
#endif
  }
  size_t settings = 0;
  for (auto p = info->settings; p && p->key; ++p) {
    ++settings;
    if (!put_string(in, p->key) || !put_string(in, p->value)) return nullptr;
  }
  const bool reuse = !b.prepared.empty() && b.prepared == in;
  if (!b.prepared.empty() && !reuse && !call(&h, Close, {}, out, 0)) return nullptr;
  b.prepared.clear();
  if (!reuse) {
    const bool graphics = h.contract == "video-draw/1" && h.capabilities != STREAMING_DRAW_PLAN;
    b.fields = 0;
    const size_t flags = graphics ? 1 : 0;
    if (!call(&h, Open, in, out, flags + (b.published ? sizeof(b.fields) : 0))) return nullptr;
    if (b.published) {
      if (!graphics || out.size() != flags + sizeof(b.fields) || settings > 32) return nullptr;
      memcpy(&b.fields, out.data() + flags, sizeof(b.fields));
      if (settings < 32 && (b.fields >> settings)) return nullptr;
      out.resize(flags);
    }
    if (graphics) {
      // Diagnostic only. An untrusted claim can never authorize a shared
      // handle or replace the checks during the actual texture import.
      if (out.size() != 1 || (out[0] && !streaming_draw_authorized(h.channel))) return nullptr;
#ifdef __APPLE__
      // Only downgrade the negotiated target if preparation failed.
      // A worker cannot grant itself a target or device by setting a flag.
      if (out[0] == 3 && (h.callbacks & drawing::MetalTarget))
        out[0] = 1;
      else
        h.callbacks &= ~drawing::MetalTarget;
#endif
      if (out[0] > 1) return nullptr;
      std::fprintf(stderr, "[draw] worker reports %s rendering\n", out[0] ? "accelerated" : "software");
    }
  }
  if (prepare) {
    b.prepared = std::move(in);
    return &h;
  }
  bool ok = true;
  if (h.contract == "video-draw/1") {
    if (info->size < sizeof(StreamingDrawOpenV1)) return nullptr;
    auto &draw = *reinterpret_cast<const StreamingDrawOpenV1 *>(info);
    h.device = draw.device;
    h.backend = draw.backend;
    ok = draw_open(h, draw);
  } else if (video::handles(h.contract)) {
    ok = video::open(h, *info);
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
}

extern "C" bool streaming_external_prepare_draw(void *broker, const StreamingOpenV1 *info) try {
  auto &b = *static_cast<Broker *>(broker);
  if (!info || b.host.contract != "video-draw/1" || b.host.capabilities == STREAMING_DRAW_PLAN ||
      !b.host.next.empty() || !(b.host.callbacks & drawing::Effect)) return false;
  StreamingDrawOpenV1 draw{};
  draw.base = *info;
  draw.base.size = sizeof(draw);
  return open_role(b, &draw.base, true) != nullptr;
} catch (...) {
  return false;
}

extern "C" void *streaming_external_open(void *broker, const StreamingOpenV1 *info) try {
  return open_role(*static_cast<Broker *>(broker), info, false);
} catch (...) {
  return nullptr;
}
} // namespace external
