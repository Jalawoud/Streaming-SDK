#include "stream_wire.h"
#include "platform.h"

namespace external::stream {
namespace {
struct Destination {
  Bytes reply;
  size_t limit;
  bool failed = false;

  static int32_t write(void *ctx, const uint8_t *data, size_t n) {
    auto &d = *static_cast<Destination *>(ctx);
    if (!d.failed && n <= d.limit - d.reply.size() && (!n || data)) {
      try {
        append(d.reply, data, n);
        return 0;
      } catch (...) {}
    }
    d.failed = true;
    return -1;
  }

  bool finish(int32_t result, Bytes &out) {
    append(out, failed ? int32_t(-1) : result);
    if (!failed && !result) append(out, reply.data(), reply.size());
    return true;
  }
};

struct ServiceCall {
  uint32_t instance, op;
  bool failed = false;
  static thread_local ServiceCall *current;

  ServiceCall(uint32_t instance, uint32_t op) : instance(instance), op(op) { current = this; }
  ~ServiceCall() { current = nullptr; }

  bool exchange(Service kind, const Bytes &data, Bytes &out) {
    if (failed || data.size() > (5u << 20) - 13) return false;
    failed = true;
    const uint32_t length = 13 + uint32_t(data.size());
    const uint8_t marker = 2;
    uint32_t size, target, operation;
    uint8_t status;
    if (!write_all(&length, 4) || !write_all(&instance, 4) || !write_all(&op, 4) ||
        !write_all(&marker, 1) || !write_all(&kind, 4) || !write_all(data.data(), data.size()) ||
        !read_exact(&size, 4) || size <= 9 || size > 13 + STREAMING_TRANSPORT_PEER_MAX_BYTES ||
        !read_exact(&target, 4) ||
        !read_exact(&operation, 4) || !read_exact(&status, 1) ||
        target != instance || operation != op || status != 3) return false;
    out.resize(size - 9);
    if (!read_exact(out.data(), out.size())) return false;
    failed = false;
    return true;
  }
};
thread_local ServiceCall *ServiceCall::current = nullptr;

int32_t peer_read(void *ctx, uint8_t *data, size_t capacity) try {
  auto *call = ServiceCall::current;
  if (!call || call != ctx || !data || !capacity || capacity > STREAMING_TRANSPORT_PEER_MAX_BYTES)
    return -1;
  Bytes in, out;
  append(in, uint32_t(capacity));
  if (!call->exchange(PeerRead, in, out)) return -1;
  Reader reply(out);
  int32_t n;
  if (!reply.read(n) || n < -2 || n > int32_t(capacity) ||
      (n > 0 && !reply.read(data, size_t(n))) || reply.left()) return -1;
  return n;
} catch (...) {
  return -1;
}

int32_t peer_write(void *ctx, const uint8_t *data, size_t length) try {
  auto *call = ServiceCall::current;
  if (!call || call != ctx || !data || !length || length > STREAMING_TRANSPORT_PEER_MAX_BYTES)
    return -1;
  Bytes in, out;
  append(in, uint32_t(length));
  append(in, data, length);
  if (!call->exchange(PeerWrite, in, out)) return -1;
  int32_t n;
  if (out.size() != sizeof(n) || !Reader(out).read(n) || n < -2 || n > int32_t(length))
    return -1;
  return n;
} catch (...) {
  return -1;
}

int32_t service(void *ctx, Service kind, const Bytes &data = {}) {
  auto *call = ServiceCall::current;
  Bytes out;
  int32_t code;
  if (!call || ctx != call || !call->exchange(kind, data, out) ||
      out.size() != sizeof(code) || !Reader(out).read(code)) return -1;
  return code;
}

uint64_t now_us() {
  auto *call = ServiceCall::current;
  Bytes out;
  uint64_t now;
  if (!call || !call->exchange(Now, {}, out) || out.size() != sizeof(now) ||
      !Reader(out).read(now)) return 0;
  return now;
}

int32_t video(void *ctx, const uint8_t *data, size_t n, uint32_t sequence,
              uint64_t source_us, uint32_t independent) {
  if (!data || !n || n > max_request || independent > 1) return -1;
  Bytes in;
  append(in, sequence);
  append(in, source_us);
  append(in, independent);
  append(in, data, n);
  return service(ctx, Video, in);
}

int32_t video_frame(void *ctx, const VsFrameV1 *frame) {
  if (!frame || frame->version != 1 || frame->size < sizeof(*frame) ||
      !frame->data || !frame->bytes || frame->bytes > max_frame ||
      frame->count > max_packets || (frame->count && !frame->packets)) return -1;
  Bytes in;
  append(in, frame->sequence);
  append(in, frame->rtp);
  append(in, frame->flags);
  append(in, frame->critical);
  append(in, frame->source_us);
  append(in, frame->receive_us);
  append(in, frame->reassembled_us);
  append(in, frame->capture_host_us);
  append(in, uint32_t(frame->count));
  append(in, frame->packets, frame->count * sizeof(VsPacket));
  append(in, frame->data, frame->bytes);
  return service(ctx, Frame, in);
}

int32_t submit(void *ctx, const char *output, const StreamingDataViewV1 *view) {
  if (!output || !view) return -1;
  const bool audio = !strcmp(output, "audio-output");
  if (!audio && strcmp(output, "data-output")) return -1;
  Bytes in;
  append(in, uint32_t(audio));
  return data::encode(in, *view) ? service(ctx, Submit, in) : -1;
}

int32_t feedback(void *ctx, const StreamingLocalFeedbackV1 *pulse) {
  if (!pulse) return -1;
  Bytes in;
  append(in, *pulse);
  return service(ctx, Feedback, in);
}

int32_t clock(void *ctx, StreamingAudioClockV1 *sample) {
  auto *call = ServiceCall::current;
  Bytes out;
  if (!call || ctx != call || !sample || !call->exchange(Clock, {}, out)) return 0;
  Reader in(out);
  int32_t available;
  return in.read(available) && available == 1 && in.read(*sample) && !in.left();
}
} // namespace

uint64_t callbacks(const StreamingMediaV1 *api) {
  const bool connected = api->capabilities == STREAMING_CONNECTED_PEER;
  if (api->capabilities && !connected) return 0;
  if (!strcmp(api->contract, "host-provider/1")) {
    if (api->size < sizeof(StreamingHostProviderV1) ||
        !reinterpret_cast<const StreamingHostProviderV1 *>(api)->call) return 0;
    if (!connected) return 1;
    return api->size >= sizeof(StreamingConnectedHostV1) &&
           reinterpret_cast<const StreamingConnectedHostV1 *>(api)->call_connected ? 3 : 0;
  }
  if (strcmp(api->contract, "session-provider/1") || api->size < sizeof(StreamingSessionProviderV1))
    return 0;
  const auto &t = *reinterpret_cast<const StreamingSessionProviderV1 *>(api);
  if (!t.negotiate || !t.start || !t.pump || !t.event || !t.stop) return 0;
  if (!connected) return 1;
  return api->size >= sizeof(StreamingConnectedSessionV1) &&
         reinterpret_cast<const StreamingConnectedSessionV1 *>(api)->negotiate_connected ? 3 : 0;
}

bool run(Worker &w, uint32_t instance, uint32_t op, Reader &in, Bytes &out) {
  const bool connected = w.api->capabilities == STREAMING_CONNECTED_PEER;
  ServiceCall call(instance, op);
  StreamingTransportPeerV1 peer{1, sizeof(StreamingTransportPeerV1), &call, peer_read, peer_write};
  if (!strcmp(w.api->contract, "host-provider/1")) {
    std::string name;
    if ((op != Command && !(connected && op == ConnectedCommand)) ||
        !get_string(in, name) || in.left() > max_request) return false;
    Destination dest{{}, name == "authorize" ? max_request : max_response};
    const auto *t = reinterpret_cast<const StreamingHostProviderV1 *>(w.api);
    const size_t n = in.left();
    if (op == ConnectedCommand) {
      const auto f = reinterpret_cast<const StreamingConnectedHostV1 *>(w.api)->call_connected;
      return dest.finish(f(w.context, name.c_str(), in.take(n), n, dest.write, &dest, &peer), out) && !call.failed;
    }
    return dest.finish(t->call(w.context, name.c_str(), in.take(n), n, dest.write, &dest), out);
  }
  const auto &t = *reinterpret_cast<const StreamingSessionProviderV1 *>(w.api);
  if (op == Negotiate || (connected && op == ConnectedNegotiate)) {
    uint32_t n;
    if (!in.read(n) || n > max_request || in.left() < n) return false;
    const auto *request = in.take(n);
    const size_t length = in.left();
    if (length > max_request) return false;
    Destination dest{{}, max_description};
    if (op == ConnectedNegotiate) {
      const auto f = reinterpret_cast<const StreamingConnectedSessionV1 *>(w.api)->negotiate_connected;
      return dest.finish(f(w.context, request, n, in.take(length), length,
                           dest.write, &dest, &peer), out) && !call.failed;
    }
    return dest.finish(t.negotiate(w.context, request, n, in.take(length), length,
                                   dest.write, &dest), out);
  }
  uint32_t offer;
  if (!in.read(offer) || offer > uint32_t(connected)) return false;
  StreamingConnectedIoV1 full{{
      1, uint32_t(offer ? sizeof(full) : sizeof(StreamingStreamIoV1)), &call, now_us,
      [](void *p) { return service(p, Stopped); }, video, submit, feedback,
      [](void *p) { service(p, Discontinuity); }, clock, video_frame}, offer ? &peer : nullptr};
  auto &io = full.io;
  int32_t status = 0;
  if (op == Start && !in.left()) status = t.start(w.context, &io);
  else if (op == Pump) {
    uint64_t wait;
    if (!in.read(wait) || in.left()) return false;
    status = t.pump(w.context, &io, wait);
  } else if (op == Event && in.left() <= max_request) {
    const size_t n = in.left();
    status = t.event(w.context, &io, in.take(n), n);
  } else if (op == Stop && !in.left()) t.stop(w.context, &io);
  else return false;
  append(out, status);
  return !call.failed;
}
} // namespace external::stream
