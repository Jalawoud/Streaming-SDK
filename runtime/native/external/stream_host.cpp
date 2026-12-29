#include "stream_wire.h"

namespace external::stream {
namespace {
struct Scope {
  const StreamingStreamIoV1 *io;
  const StreamingTransportPeerV1 *peer;
};
using Dispatch = size_t (*)(const Scope *, const uint8_t *, size_t, uint8_t *, size_t);
extern "C" int32_t streaming_external_stream(const void *, const uint8_t *, size_t,
                                             const Scope *, Dispatch, bool, StreamingWriteV1,
                                             void *, size_t);
size_t dispatch(const Scope *, const uint8_t *, size_t, uint8_t *, size_t);

bool valid(const StreamingTransportPeerV1 *peer) {
  return peer && peer->version == 1 && peer->size >= sizeof(*peer) &&
         peer->context && peer->read && peer->write;
}

int32_t collect(void *ctx, Operation op, const Bytes &in, StreamingWriteV1 write,
                void *destination, size_t limit, const StreamingTransportPeerV1 *peer = nullptr) {
  if (peer) {
    if (!valid(peer) || !write || !ctx) return -1;
    const auto &h = *static_cast<const Host *>(ctx);
    if (h.capabilities != STREAMING_CONNECTED_PEER) return -1;
    const Scope scope{nullptr, peer};
    Bytes request;
    append(request, h.instance);
    append(request, uint32_t(op));
    append(request, in.data(), in.size());
    return streaming_external_stream(h.channel, request.data(), request.size(), &scope,
                                     dispatch, true, write, destination, limit);
  }
  Bytes out;
  int32_t status;
  if (!write || !call(ctx, op, in, out, sizeof(status) + limit)) return -1;
  Reader reply(out);
  if (!reply.read(status)) return -1;
  if (status || !reply.left()) return status;
  const size_t n = reply.left();
  return write(destination, reply.take(n), n) == 0 ? 0 : -1;
}

int32_t command_connected(void *ctx, const char *name, const uint8_t *args, size_t n,
                StreamingWriteV1 write, void *destination, const StreamingTransportPeerV1 *peer) try {
  Bytes in;
  if (n > max_request || (n && !args) || !put_string(in, name)) return -1;
  append(in, args, n);
  return collect(ctx, peer ? ConnectedCommand : Command, in, write, destination,
                 !strcmp(name, "authorize") ? max_request : max_response, peer);
} catch (...) {
  return -1;
}

int32_t negotiate_connected(void *ctx, const uint8_t *request, size_t bytes,
                  const uint8_t *handoff, size_t length,
                  StreamingWriteV1 write, void *destination, const StreamingTransportPeerV1 *peer) try {
  if (bytes > max_request || length > max_request || (bytes && !request) ||
      (length && !handoff)) return -1;
  Bytes in;
  append(in, uint32_t(bytes));
  append(in, request, bytes);
  append(in, handoff, length);
  return collect(ctx, peer ? ConnectedNegotiate : Negotiate, in, write, destination, max_description, peer);
} catch (...) {
  return -1;
}

// Reconstruct aligned, temporary views for the trusted viewer callback.
// The viewer separately checks codec, HDR, timing, cancellation and queue
// policy. Neither the packet map nor the byte span escapes this call.
int32_t frame(const StreamingStreamIoV1 &io, Reader &in) {
  VsFrameV1 v{};
  v.version = 1;
  v.size = sizeof(v);
  uint32_t count;
  if (io.size < sizeof(io) || !io.video_frame ||
      !in.read(v.sequence) || !in.read(v.rtp) || !in.read(v.flags) ||
      (v.flags & ~(VS_INDEPENDENT | VS_HDR_ACTIVE)) ||
      !in.read(v.critical) || !in.read(v.source_us) || !in.read(v.receive_us) ||
      !in.read(v.reassembled_us) || !in.read(v.capture_host_us) ||
      !in.read(count) || count > max_packets || v.critical > count ||
      v.receive_us > v.reassembled_us ||
      (count && !(v.flags & VS_INDEPENDENT))) return -1;
  std::vector<VsPacket> packets(count);
  if (!in.read(packets.data(), count * sizeof(VsPacket)) || !in.left() ||
      in.left() > max_frame) return -1;
  size_t left = in.left();
  for (size_t i = 0; i < count; ++i) {
    const auto &p = packets[i];
    if (!p.size || p.size > left || p.flags > VS_RECORD_START ||
        (p.flags == VS_LOST && (!i || i < v.critical))) return -1;
    left -= p.size;
  }
  if (count && left) return -1;
  v.count = count;
  v.packets = count ? packets.data() : nullptr;
  v.bytes = in.left();
  v.data = in.take(v.bytes);
  return io.video_frame(io.context, &v);
}

// No table pointer or callback destination is obtained from the worker.
// This capability exists only during one host-initiated session call.
size_t dispatch(const Scope *scope, const uint8_t *request, size_t len,
                uint8_t *out, size_t capacity) try {
  Reader in(request, len);
  uint32_t service;
  if (!in.read(service) || capacity < sizeof(int32_t) + sizeof(StreamingAudioClockV1)) return 0;
  int32_t code = -1;
  const auto *io = scope->io;
  if (service == PeerRead || service == PeerWrite) {
    auto *peer = scope->peer;
    if (!valid(peer)) return 0;
    uint32_t n;
    if (!in.read(n) || !n || n > STREAMING_TRANSPORT_PEER_MAX_BYTES) return 0;
    if (service == PeerRead) {
      if (in.left() || n > capacity - sizeof(code)) return 0;
      code = peer->read(peer->context, out + sizeof(code), n);
    } else {
      if (in.left() != n) return 0;
      code = peer->write(peer->context, in.take(n), n);
    }
    if (code < -2 || code > int32_t(n)) return 0;
    memcpy(out, &code, sizeof(code));
    return sizeof(code) + (service == PeerRead && code > 0 ? size_t(code) : 0);
  }
  if (!io) return 0;
  switch (service) {
  case Now: {
    if (in.left()) return 0;
    const uint64_t now = io->now_us();
    memcpy(out, &now, sizeof(now));
    return sizeof(now);
  }
  case Stopped:
    if (in.left()) return 0;
    code = io->stopped(io->context);
    break;
  case Video: {
    uint32_t sequence, independent;
    uint64_t source;
    if (!in.read(sequence) || !in.read(source) || !in.read(independent) ||
        independent > 1 || !in.left() || in.left() > max_request) return 0;
    const size_t n = in.left();
    code = io->video(io->context, in.take(n), n, sequence, source, independent);
    break;
  }
  case Frame:
    code = frame(*io, in);
    break;
  case Submit: {
    uint32_t audio;
    data::View value;
    if (!in.read(audio) || audio > 1 || !value.decode(in)) return 0;
    code = io->submit(io->context, audio ? "audio-output" : "data-output", &value.view);
    break;
  }
  case Feedback: {
    StreamingLocalFeedbackV1 pulse;
    if (!in.read(pulse) || in.left()) return 0;
    if (pulse.duration_ms && pulse.duration_ms <= 250) code = io->feedback(io->context, &pulse);
    break;
  }
  case Discontinuity:
    if (in.left()) return 0;
    io->discontinuity(io->context);
    code = 0;
    break;
  case Clock: {
    if (in.left()) return 0;
    StreamingAudioClockV1 sample{};
    code = io->audio_clock(io->context, &sample);
    if (code == 1) {
      memcpy(out, &code, sizeof(code));
      memcpy(out + sizeof(code), &sample, sizeof(sample));
      return sizeof(code) + sizeof(sample);
    }
    break;
  }
  default:
    return 0;
  }
  memcpy(out, &code, sizeof(code));
  return sizeof(code);
} catch (...) {
  return 0;
}

int32_t invoke(void *ctx, Operation op, const StreamingStreamIoV1 *io,
               const uint8_t *data = nullptr, size_t bytes = 0) try {
  if (!ctx || !io || io->version != 1 || io->size < offsetof(StreamingStreamIoV1, video_frame) ||
      !io->now_us || !io->stopped || !io->video || !io->submit || !io->feedback ||
      !io->discontinuity || !io->audio_clock || bytes > max_request ||
      (bytes && !data)) return -1;
  const auto &h = *static_cast<Host *>(ctx);
  if (h.contract != "session-provider/1") return -1;
  const auto *peer = io->size >= sizeof(StreamingConnectedIoV1) &&
      h.capabilities == STREAMING_CONNECTED_PEER ?
      reinterpret_cast<const StreamingConnectedIoV1 *>(io)->peer : nullptr;
  if (peer && !valid(peer)) return -1;
  const Scope scope{io, peer};
  Bytes request;
  append(request, h.instance);
  append(request, uint32_t(op));
  append(request, uint32_t(peer != nullptr));
  append(request, data, bytes);
  return streaming_external_stream(h.channel, request.data(), request.size(), &scope,
                                   dispatch, peer != nullptr, nullptr, nullptr, 0);
} catch (...) {
  return -1;
}
} // namespace

bool table(StreamingMediaV1 *api, uint64_t callbacks) {
  const bool connected = api->capabilities == STREAMING_CONNECTED_PEER;
  if ((!connected && api->capabilities) || callbacks != (connected ? 3u : 1u)) return false;
  if (!strcmp(api->contract, "host-provider/1")) {
    auto &t = *reinterpret_cast<StreamingConnectedHostV1 *>(api);
    api->size = connected ? sizeof(t) : sizeof(t.host);
    t.host.call = [](void *ctx, const char *name, const uint8_t *args, size_t n,
                     StreamingWriteV1 write, void *destination) {
      return command_connected(ctx, name, args, n, write, destination, nullptr);
    };
    if (connected) t.call_connected = command_connected;
    return true;
  }
  if (strcmp(api->contract, "session-provider/1")) return false;
  auto &full = *reinterpret_cast<StreamingConnectedSessionV1 *>(api);
  auto &t = full.session;
  api->size = connected ? sizeof(full) : sizeof(t);
  t.negotiate = [](void *ctx, const uint8_t *args, size_t n, const uint8_t *handoff, size_t length,
                   StreamingWriteV1 write, void *destination) {
    return negotiate_connected(ctx, args, n, handoff, length, write, destination, nullptr);
  };
  if (connected) full.negotiate_connected = negotiate_connected;
  t.start = [](void *ctx, const StreamingStreamIoV1 *io) { return invoke(ctx, Start, io); };
  t.pump = [](void *ctx, const StreamingStreamIoV1 *io, uint64_t wait) {
    return invoke(ctx, Pump, io, reinterpret_cast<const uint8_t *>(&wait), sizeof(wait));
  };
  t.event = [](void *ctx, const StreamingStreamIoV1 *io, const uint8_t *data, size_t n) {
    return invoke(ctx, Event, io, data, n);
  };
  t.stop = [](void *ctx, const StreamingStreamIoV1 *io) { invoke(ctx, Stop, io); };
  return true;
}
} // namespace external::stream
