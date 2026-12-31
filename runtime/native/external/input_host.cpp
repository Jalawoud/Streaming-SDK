#include "input_wire.h"
#include "input_sdl.h"
#include "data_wire.h"
#include <memory>
#include <utility>

namespace external {
namespace {
using namespace input;

// The viewer owns focus and its 'background input' preference. Its decision
// applies only to the next controller snapshot on the viewer thread.
thread_local int input_mode = 0; // 1 foreground, 2 allowed background controls
// Keep the trusted primary separate from provider reports. One sample is
// consumed by the corresponding viewer poll, never by a plugin callback.
thread_local uint64_t primary_input = 0;

template <Op op, typename Event, typename Report>
int32_t mapping(void *ctx, const Event *event, Report *reports, uint32_t capacity) try {
  if (!event || !reports || capacity > 16) return -1;
  Bytes request, reply;
  append(request, *event);
  append(request, capacity);
  const size_t limit = sizeof(int32_t) + capacity * sizeof(Report);
  bool report = false;
  if constexpr (op == Map)
    report = event->base.kind == STREAMING_FOCUSED_POLL &&
             (static_cast<Host *>(ctx)->capabilities & STREAMING_LOCAL_FEEDBACK_SOURCE);
  if (!(report ? with_report(ctx, op, {}, {request.data(), request.size()}, reply, limit) :
                 call(ctx, op, request, reply, limit))) return -1;
  Reader r(reply);
  int32_t n;
  if (!r.read(n)) return -1;
  if (n == STREAMING_DESKTOP_DEFAULT && !r.left()) return n;
  if (n < 0 || uint32_t(n) > capacity || r.left() != n * sizeof(Report)) return -1;
  // Capture validates every report and applies focus and watch-only policy
  // to the whole batch before dispatching any of it.
  return r.read(reports, r.left()) ? n : -1;
} catch (...) {
  return -1;
}

struct Pads {
  void *devices;
  PadPoll latest{};
  DeviceReview review{};
  bool focused = false;
  ~Pads() { sdl_close(devices); }
};

Pads &pads(void *ctx) { return *static_cast<Pads *>(static_cast<Host *>(ctx)->extra); }

using Consent = std::unique_ptr<void, decltype(&streaming_pad_payload_release)>;
Consent payload_consent(void *ctx) {
  auto &owner = pads(ctx);
  return Consent(owner.focused ? sdl_payload_hold(owner.devices) : nullptr,
                 streaming_pad_payload_release);
}

int32_t map_pads(void *ctx, const StreamingPadSnapshotV1 *samples,
                 StreamingPadV1 *out, uint32_t count) try {
  if (count > pad_limit || (count && (!out || !samples))) return -1;
  Bytes request, reply;
  append(request, count);
  append(request, samples, sizeof(*samples) * count);
  const size_t size = sizeof(*out) * count;
  if (!call(ctx, PadMap, request, reply, size) || reply.size() != size) return -1;
  if (size) memcpy(out, reply.data(), size);
  return 0;
} catch (...) {
  return -1;
}

int32_t pad_effect(void *ctx, uint32_t token, uint8_t slot, const StreamingFeedbackV1 *effect) try {
  if (!token || slot >= pad_limit || !effect || effect->bytes) return -1;
  Bytes request, reply;
  append(request, token);
  append(request, slot);
  append(request, effect, offsetof(StreamingFeedbackV1, data));
  int32_t status;
  if (!call(ctx, PadEffect, request, reply, sizeof(status)) || reply.size() != sizeof(status) ||
      !Reader(reply).read(status) || (status != 0 && status != 1)) return -1;
  return status;
} catch (...) {
  return -1;
}

int32_t surface(void *ctx, uint8_t index, StreamingSurfaceV1 *out) try {
  if (!index || !out || !pads(ctx).latest.count) return -1;
  Bytes request, reply;
  append(request, index);
  int32_t status;
  if (!call(ctx, Surface, request, reply, sizeof(status) + sizeof(*out))) return -1;
  Reader reader(reply);
  if (!reader.read(status) || (status != 0 && status != 1) ||
      (status == 1 && !reader.read(*out)) || reader.left()) return -1;
  return status;
} catch (...) {
  return -1;
}

int32_t attributes(void *ctx, uint8_t index, uint8_t *out, uint32_t capacity) try {
  if (index || !out || !capacity || capacity > 256 || !pads(ctx).latest.count) return -1;
  Bytes request, reply;
  append(request, capacity);
  if (!call(ctx, Attributes, request, reply, capacity) || reply.size() != capacity) return -1;
  memcpy(out, reply.data(), capacity);
  return int32_t(capacity);
} catch (...) {
  return -1;
}

void payload(void *ctx, uint32_t kind, uint32_t sequence, const StreamingDataViewV1 *view) try {
  if (!view || !view->bytes || view->bytes > UINT16_MAX ||
      (kind != STREAMING_WAVEFORM && kind != STREAMING_DEVICE_REPORT)) return;
  const auto consent = payload_consent(ctx);
  if (!consent) return;
  Bytes request, reply;
  append(request, kind);
  append(request, sequence);
  if (data::encode(request, *view)) call(ctx, Payload, request, reply, 0);
} catch (...) {
  // No direct physical effect may result from a failed worker notification.
}

// A legacy controller table can request samples via its existing SDL2
// details and battery queries. The operation grant and attachment approval
// still come from the viewer. Never send data for a missing interface.
uint8_t pad_features(void *ctx) {
  const auto mask = static_cast<const Host *>(ctx)->callbacks;
  if (mask & input::telemetry_callback) return Both;
  return ((mask & bit(Details)) ? Sensors : 0) |
         ((mask & (bit(Battery) | bit(BatteryAt))) ? Power : 0);
}

int32_t controllers(void *ctx, StreamingControllerV1 *out, uint32_t capacity) try {
  Pads &local = pads(ctx);
  Snapshot snapshot{};
  const auto mode = std::exchange(input_mode, 0);
  local.focused = mode == 1;
  const auto features = pad_features(ctx);
  Consent telemetry(features && mode == 1 ? sdl_telemetry_hold(local.devices) : nullptr,
                    streaming_pad_payload_release);
  if (!out || capacity > pad_limit ||
      !sdl_snapshot(local.devices, snapshot, mode != 0, mode == 1 && bool(telemetry),
                    &local.review, local.focused, features)) return -1;
  Bytes request, reply;
  append(request, capacity);
  append(request, snapshot);
  if (!call(ctx, Controllers, request, reply, sizeof(PadPoll))) return -1;
  PadPoll poll;
  if (reply.size() != sizeof(poll) || !Reader(reply).read(poll) || poll.count > capacity ||
      (poll.has_details != 0 && poll.has_details != 1)) return -1;
  for (uint32_t i = 0; i < poll.count; ++i) {
    if (poll.pads[i].family > 4 || poll.attached[i] > 1 ||
        poll.battery[i] < -1 || poll.battery[i] > 1) return -1;
  }
  // The viewer also checks the battery, capability, contact and motion
  // records before using them. Never pass a worker-selected array index.
  local.latest = poll;
  const auto &first = snapshot.pads[0];
  // The legacy API reports player one by count. attached[] starts at 1.
  if (first.token && poll.count)
    primary_input = (uint64_t(first.token) << 32) | first.buttons;
  memcpy(out, poll.pads, sizeof(*out) * poll.count);
  return int32_t(poll.count);
} catch (...) {
  return -1;
}

int32_t attached(void *ctx, uint8_t i) {
  const auto &p = pads(ctx).latest;
  return i < p.count ? p.attached[i] : 0;
}

int32_t battery_at(void *ctx, uint8_t i, uint8_t *state, uint8_t *percent) {
  const auto &p = pads(ctx).latest;
  if (i >= p.count) return 0;
  if (p.battery[i] == 1) {
    *state = p.state[i];
    *percent = p.percent[i];
  }
  return p.battery[i];
}

int32_t battery(void *ctx, uint8_t *state, uint8_t *percent) {
  return battery_at(ctx, 0, state, percent);
}

int32_t details(void *ctx, StreamingPadDetailsV2 *out) {
  const auto &p = pads(ctx).latest;
  if (!p.count || !p.has_details) return 0;
  *out = p.details;
  return 1;
}

void feedback(void *ctx, const StreamingFeedbackV1 *effect) try {
  if (!effect || effect->bytes > sizeof(effect->data)) return;
  Consent consent(nullptr, streaming_pad_payload_release);
  switch (effect->kind) {
    case STREAMING_MOTORS: case STREAMING_LOCAL_MOTORS: case STREAMING_TRIGGERS:
    case STREAMING_MOTION_RATE: case STREAMING_FEEDBACK_RESET:
      if (effect->bytes) return;
      break;
    case STREAMING_WAVEFORM: case STREAMING_DEVICE_REPORT:
      consent = payload_consent(ctx);
      if (!effect->bytes || !consent) return;
      break;
    default: return;
  }
  // Only a host-issued scalar effect can result in a physical haptic call.
  // Approved payloads are notifications only. Never serialize unused bytes.
  Bytes request, reply;
  append(request, effect, offsetof(StreamingFeedbackV1, data));
  append(request, effect->data, effect->bytes);
  Feedback target{};
  if (!call(ctx, Rumble, request, reply, sizeof(target)) || reply.size() != sizeof(target) ||
      !Reader(reply).read(target)) target = {};
  // A worker crash cannot suppress an authorized stop.
  sdl_feedback(pads(ctx).devices, target, *effect);
} catch (...) {
  sdl_feedback(pads(ctx).devices, {}, *effect);
}

// The session owner delivers only the fields, messages and access units
// selected for this hook. Its dedicated thread owns the following calls.
// A proposal is a request, never a channel, endpoint or authority.
template <Op op, typename T>
void observe(void *ctx, const T *sample) try {
  Bytes request, reply;
  append(request, *sample);
  call(ctx, op, request, reply, 0);
} catch (...) {
  // Optional statistics may be lost under memory pressure.
}

void arrival(void *ctx, const StreamingArrivalV1 *sample, const uint8_t *bytes) try {
  if (!sample || (bytes && sample->bytes > LIMIT - sizeof(*sample))) return;
  Bytes request, reply;
  append(request, *sample);
  if (bytes) append(request, bytes, sample->bytes);
  call(ctx, Arrival, request, reply, 0);
} catch (...) {}
void gap(void *ctx, uint64_t count) { observe<Gap>(ctx, &count); }

void connected(void *ctx, const uint8_t *data, size_t size) try {
  if (size > context_limit || (size && !data)) return;
  Bytes request, reply;
  append(request, data, size);
  call(ctx, Connected, request, reply, 0);
} catch (...) {}

void message(void *ctx, uint32_t id, const uint8_t *data, size_t size) try {
  if (size > 65500 || (size && !data)) return;
  Bytes request, reply;
  append(request, id);
  append(request, data, size);
  call(ctx, Message, request, reply, 0);
} catch (...) {}

int32_t prepare(void *ctx, const uint8_t *data, size_t size) try {
  if (size > context_limit || (size && !data)) return -1;
  Bytes request, reply;
  append(request, data, size);
  int32_t decision;
  if (!call(ctx, Prepare, request, reply, sizeof(decision)) ||
      reply.size() != sizeof(decision) || !Reader(reply).read(decision)) return -1;
  // A lost or malformed review must request cleanup, never acceptance.
  return decision == 0 || decision == 1 ? decision : -1;
} catch (...) {
  return -1;
}

int32_t poll(void *ctx, uint64_t now, StreamingProposalV1 *proposal, uint8_t *bytes,
             uint32_t capacity) try {
  if (!proposal || capacity > proposal_limit || (capacity && !bytes)) return -1;
  Bytes request, reply;
  append(request, now);
  append(request, capacity);
  int32_t kind;
  if (!call(ctx, Poll, request, reply, sizeof(kind) + sizeof(*proposal) + capacity)) return -1;
  Reader r(reply);
  if (!r.read(kind)) return -1;
  if (kind == STREAMING_HOOK_IDLE) return r.left() ? -1 : kind;
  StreamingProposalV1 result{};
  if (!r.read(result) || result.length > capacity || r.left() != result.length ||
      (kind != STREAMING_HOOK_MESSAGE && kind != STREAMING_HOOK_REQUEST &&
       kind != STREAMING_HOOK_VIEWER && kind != STREAMING_HOOK_PEER) ||
      !r.read(bytes, result.length)) return -1;
  *proposal = result;
  return kind;
} catch (...) {
  return -1;
}

void result(void *ctx, uint32_t tag, int32_t accepted, const uint8_t *data, size_t size) try {
  if (size > context_limit || (size && !data)) return;
  Bytes request, reply;
  append(request, tag);
  append(request, accepted);
  append(request, data, size);
  call(ctx, Result, request, reply, 0);
} catch (...) {}
}  // namespace

extern "C" void streaming_external_input_focus(int mode) {
  primary_input = 0;
  input_mode = mode == 1 || mode == 2 ? mode : 0;
}

extern "C" uint64_t streaming_external_input_primary() {
  return std::exchange(primary_input, 0);
}

// Called only by the owner of an isolated legacy source. Copy values in
// both directions. No borrowed buffer or SDL handle survives the call.
extern "C" void streaming_external_input_choices(void *ctx, const uint32_t *tokens,
                                                  uint16_t identify, uint16_t share) {
  auto &review = pads(ctx).review;
  memcpy(review.tokens, tokens, sizeof(review.tokens));
  review.identify = identify;
  review.share = share;
}

extern "C" bool streaming_external_input_devices(void *ctx, DeviceView *rows) {
  const auto &review = pads(ctx).review;
  memcpy(rows, review.rows, sizeof(review.rows));
  return pad_features(ctx) != 0;
}

extern "C" void streaming_external_pad_policy(void *ctx, void *policy) {
  sdl_policy(pads(ctx).devices, policy);
}

bool input_open(Host &h, const StreamingOpenV1 &) {
  if (h.contract == "controller-source/1" && h.capabilities != STREAMING_PAD_SNAPSHOT) {
    auto local = std::make_unique<Pads>();
    local->devices = sdl_open();
    if (!local->devices) return false;
    h.extra = local.release();
  }
  return true;
}

void input_close(Host &h) {
  if (h.contract == "controller-source/1") delete static_cast<Pads *>(h.extra);
  h.extra = nullptr;
}

bool input_table(StreamingMediaV1 *table, uint64_t mask) {
  using namespace input;
  const auto caps = table->capabilities;
  if (!mask) return false;

  if (!strcmp(table->contract, "desktop-input/1")) {
    if ((caps & ~STREAMING_LOCAL_FEEDBACK_SOURCE) == STREAMING_EXTENDED_ROLE && mask == bit(Map)) {
      table->size = sizeof(StreamingMapperV1);
      reinterpret_cast<StreamingMapperV1 *>(table)->map = mapping<Map, StreamingFocusedEventV1, StreamingInputReportV1>;
    } else if ((caps & ~STREAMING_LOCAL_FEEDBACK_SOURCE) == 0 && mask == bit(Desktop)) {
      table->size = sizeof(*table);
      table->desktop = mapping<Desktop, StreamingDesktopEventV1, StreamingDesktopReportV1>;
    } else return false;
    return true;
  }
  if (!strcmp(table->contract, "controller-source/1")) {
    if (caps == STREAMING_PAD_SNAPSHOT) {
      if (!(mask & bit(PadMap)) || (mask & ~(bit(PadMap) | bit(PadEffect)))) return false;
      auto *t = reinterpret_cast<StreamingPadSnapshotSourceV1 *>(table);
      table->size = sizeof(*t);
      t->map = map_pads;
      if (mask & bit(PadEffect)) t->feedback_at = pad_effect;
      return true;
    }
    if (caps & ~(STREAMING_ROLE_V2 | STREAMING_CONTROLLER_BATTERY | STREAMING_DATA_VIEW) || !(mask & bit(Controllers)) ||
        (mask & ~(bit(Controllers) | bit(Battery) | pad_v2 | telemetry_callback)) ||
        (bool(mask & bit(Battery)) != bool(caps & STREAMING_CONTROLLER_BATTERY)) ||
        (bool(mask & bit(Payload)) != bool(caps & STREAMING_DATA_VIEW)) ||
        ((mask & pad_v2) && !(caps & STREAMING_ROLE_V2)) ||
        ((mask & bit(BatteryAt)) && !(mask & bit(Attached)))) return false;
    auto *t = reinterpret_cast<StreamingPadSourceV2 *>(table);
    table->controllers = controllers;
    table->size = sizeof(*t);
    if (mask & bit(Battery)) t->controller.battery = battery;
    if (mask & bit(Attached)) t->attached = attached;
    if (mask & bit(BatteryAt)) t->battery_at = battery_at;
    if (mask & bit(Details)) t->details = details;
    if (mask & bit(Surface)) t->surface = surface;
    if (mask & bit(Attributes)) t->attributes = attributes;
    if (mask & bit(Payload)) {
      auto *ex = reinterpret_cast<StreamingPadSourceExV2 *>(table);
      table->size = sizeof(*ex);
      ex->payload = payload;
    }
    if (mask & bit(Rumble)) t->feedback = feedback;
    return true;
  }
  if (!strcmp(table->contract, "session-hooks/1")) {
    if ((caps & ~STREAMING_EXTENDED_FACTS) || (mask & ~samples) ||
        ((mask & (bit(Counters) | bit(Prepare))) && !(caps & STREAMING_EXTENDED_FACTS)) ||
        (bool(mask & bit(Poll)) != bool(mask & bit(Result)))) return false;
    auto *t = reinterpret_cast<StreamingSessionHooksExV1 *>(table);
    table->size = sizeof(*t);
    auto &cb = t->hooks;
    if (mask & bit(Connected)) cb.connected = connected;
    if (mask & bit(Message)) cb.message = message;
    if (mask & bit(Prepare)) t->prepare = prepare;
    if (mask & bit(Block)) cb.block = observe<Block, StreamingBlockV1>;
    if (mask & bit(Arrival)) cb.arrival = arrival;
    if (mask & bit(Decoded)) cb.decoded = observe<Decoded, StreamingDecodedV1>;
    if (mask & bit(Presentation)) cb.presentation = observe<Presentation, StreamingPresentationV1>;
    if (mask & bit(Clock)) cb.clock = observe<Clock, StreamingAudioClockV1>;
    if (mask & bit(Gap)) cb.gap = gap;
    if (mask & bit(Counters)) t->counters = observe<Counters, StreamingCountersV1>;
    if (mask & bit(Poll)) { cb.poll = poll; cb.result = result; }
    return true;
  }
  return false;
}
}  // namespace external
