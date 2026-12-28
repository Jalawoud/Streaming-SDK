#include "input_wire.h"
#include "input_sdl.h"
#include <memory>
#include <utility>

namespace external {
namespace {
using namespace input;

// The viewer owns focus and its 'background input' preference. Its decision
// applies only to the next controller snapshot on the viewer thread.
thread_local bool allow_input = false;

template <Op op, typename Event, typename Report>
int32_t mapping(void *ctx, const Event *event, Report *reports, uint32_t capacity) try {
  if (!event || !reports || capacity > 16) return -1;
  Bytes request, reply;
  append(request, *event);
  append(request, capacity);
  if (!call(ctx, op, request, reply, sizeof(int32_t) + capacity * sizeof(Report))) return -1;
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
  ~Pads() { sdl_close(devices); }
};

Pads &pads(void *ctx) { return *static_cast<Pads *>(static_cast<Host *>(ctx)->extra); }

int32_t controllers(void *ctx, StreamingControllerV1 *out, uint32_t capacity) try {
  Pads &local = pads(ctx);
  Snapshot snapshot{};
  const bool enabled = std::exchange(allow_input, false);
  if (!out || capacity > pad_limit || !sdl_snapshot(local.devices, snapshot, enabled)) return -1;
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
  if (!effect || effect->bytes != 0) return;
  switch (effect->kind) {
    case STREAMING_MOTORS: case STREAMING_LOCAL_MOTORS: case STREAMING_TRIGGERS:
    case STREAMING_MOTION_RATE: case STREAMING_FEEDBACK_RESET: break;
    default: return;
  }
  // Only a host-issued scalar effect can result in a physical haptic call.
  // Don't forward raw device reports, waveform data or unused array bytes.
  Bytes request, reply;
  append(request, effect, offsetof(StreamingFeedbackV1, data));
  Feedback target{};
  if (!call(ctx, Rumble, request, reply, sizeof(target)) || reply.size() != sizeof(target) ||
      !Reader(reply).read(target)) target = {};
  // A worker crash cannot suppress an authorized stop.
  sdl_feedback(pads(ctx).devices, target, *effect);
} catch (...) {
  sdl_feedback(pads(ctx).devices, {}, *effect);
}

// Observation is one way. The worker receives sample metadata, never paired
// host data, protocol buffers, access units or a route to issue requests.
template <Op op, typename T>
void observe(void *ctx, const T *sample) try {
  Bytes request, reply;
  append(request, *sample);
  call(ctx, op, request, reply, 0);
} catch (...) {
  // Optional statistics may be lost under memory pressure.
}

void arrival(void *ctx, const StreamingArrivalV1 *sample, const uint8_t *) { observe<Arrival>(ctx, sample); }
void gap(void *ctx, uint64_t count) { observe<Gap>(ctx, &count); }
int32_t poll(void *ctx, uint64_t now, StreamingProposalV1 *, uint8_t *, uint32_t) {
  observe<Poll>(ctx, &now);
  return STREAMING_HOOK_IDLE;
}
void result(void *, uint32_t, int32_t, const uint8_t *, size_t) {}
}  // namespace

extern "C" void streaming_external_input_focus(int enabled) { allow_input = enabled != 0; }

bool input_open(Host &h, const StreamingOpenV1 &) {
  if (h.contract == "controller-source/1") {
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
    if (caps == STREAMING_EXTENDED_ROLE && mask == bit(Map)) {
      table->size = sizeof(StreamingMapperV1);
      reinterpret_cast<StreamingMapperV1 *>(table)->map = mapping<Map, StreamingFocusedEventV1, StreamingInputReportV1>;
    } else if (caps == 0 && mask == bit(Desktop)) {
      table->size = sizeof(*table);
      table->desktop = mapping<Desktop, StreamingDesktopEventV1, StreamingDesktopReportV1>;
    } else return false;
    return true;
  }
  if (!strcmp(table->contract, "controller-source/1")) {
    if (caps & ~(STREAMING_ROLE_V2 | STREAMING_CONTROLLER_BATTERY) || !(mask & bit(Controllers)) ||
        (mask & ~(bit(Controllers) | bit(Battery) | pad_v2)) ||
        (bool(mask & bit(Battery)) != bool(caps & STREAMING_CONTROLLER_BATTERY)) ||
        ((mask & pad_v2) && !(caps & STREAMING_ROLE_V2)) ||
        ((mask & bit(BatteryAt)) && !(mask & bit(Attached)))) return false;
    auto *t = reinterpret_cast<StreamingPadSourceV2 *>(table);
    table->controllers = controllers;
    table->size = sizeof(*t);
    if (mask & bit(Battery)) t->controller.battery = battery;
    if (mask & bit(Attached)) t->attached = attached;
    if (mask & bit(BatteryAt)) t->battery_at = battery_at;
    if (mask & bit(Details)) t->details = details;
    if (mask & bit(Rumble)) t->feedback = feedback;
    return true;
  }
  if (!strcmp(table->contract, "session-hooks/1")) {
    if ((caps & ~STREAMING_EXTENDED_FACTS) || (mask & ~samples) ||
        ((mask & bit(Counters)) && !(caps & STREAMING_EXTENDED_FACTS))) return false;
    auto *t = reinterpret_cast<StreamingSessionHooksExV1 *>(table);
    table->size = sizeof(*t);
    auto &cb = t->hooks;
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
