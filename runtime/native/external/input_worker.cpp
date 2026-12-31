#include "input_wire.h"
#ifndef STREAMING_MEDIA_HEADLESS
#include "input_sdl.h"
#include "data_wire.h"
#include <SDL.h>
#endif

namespace external {
namespace {
using namespace input;

uint64_t controller_mask(const StreamingMediaV1 *api) {
  if (api->capabilities == STREAMING_PAD_SNAPSHOT) {
    if (api->controllers || api->size < sizeof(StreamingPadSnapshotSourceV1)) return 0;
    auto *t = reinterpret_cast<const StreamingPadSnapshotSourceV1 *>(api);
    if (!t->map) return 0;
    return bit(PadMap) | (t->feedback_at ? bit(PadEffect) : 0);
  }
#ifdef STREAMING_MEDIA_HEADLESS
  // An SDL-free worker cannot provide a mirror or private event queue.
  // Reject the legacy ABI at inspection, before opening any callback.
  return 0;
#else
  if (!api->controllers || (api->capabilities & ~(STREAMING_CONTROLLER_BATTERY | STREAMING_ROLE_V2 |
                                                  STREAMING_DATA_VIEW))) return 0;
  uint64_t mask = bit(Controllers);
  if (api->capabilities & STREAMING_DATA_VIEW) {
    if (!(api->capabilities & STREAMING_ROLE_V2) || api->size < sizeof(StreamingPadSourceExV2) ||
        !reinterpret_cast<const StreamingPadSourceExV2 *>(api)->payload) return 0;
    mask |= bit(Payload);
  }
  if (api->capabilities & STREAMING_CONTROLLER_BATTERY) {
    if (api->size < sizeof(StreamingControllerMediaV1) ||
        !reinterpret_cast<const StreamingControllerMediaV1 *>(api)->battery) return 0;
    mask |= bit(Battery);
  }
  if (api->capabilities & STREAMING_ROLE_V2) {
    if (api->size < sizeof(StreamingPadSourceV2)) return 0;
    const auto *t = reinterpret_cast<const StreamingPadSourceV2 *>(api);
    if (t->battery_at && !t->attached) return 0;
    if (t->details) mask |= bit(Details);
    if (t->surface) mask |= bit(Surface);
    if (t->attributes) mask |= bit(Attributes);
    if (t->feedback) mask |= bit(Rumble);
    if (t->attached) mask |= bit(Attached);
    if (t->battery_at) mask |= bit(BatteryAt);
  }
  return mask;
#endif
}

uint64_t hooks_mask(const StreamingMediaV1 *api) {
  if (api->size < sizeof(StreamingSessionHooksV1) || (api->capabilities & ~STREAMING_EXTENDED_FACTS)) return 0;
  const auto *t = reinterpret_cast<const StreamingSessionHooksV1 *>(api);
  if (!!t->poll != !!t->result) return 0;
  uint64_t mask = 0;
  if (t->connected) mask |= bit(Connected);
  if (t->message) mask |= bit(Message);
  if (t->block) mask |= bit(Block);
  if (t->arrival) mask |= bit(Arrival);
  if (t->decoded) mask |= bit(Decoded);
  if (t->presentation) mask |= bit(Presentation);
  if (t->clock) mask |= bit(Clock);
  if (t->gap) mask |= bit(Gap);
  if (t->poll) mask |= bit(Poll) | bit(Result);
  if (api->capabilities & STREAMING_EXTENDED_FACTS) {
    if (api->size < sizeof(StreamingSessionHooksExV1)) return 0;
    const auto *facts = reinterpret_cast<const StreamingSessionHooksExV1 *>(api);
    if (facts->counters) mask |= bit(Counters);
    if (facts->prepare) mask |= bit(Prepare);
  }
  return mask;
}

#ifndef STREAMING_MEDIA_HEADLESS
// Recreate the two focused desktop shortcut notifications in this worker's
// private SDL queue. This gives event watchers no window or global input API.
void shortcut(const StreamingDesktopEventV1 &e) {
  if (!(e.flags & STREAMING_INPUT_WATCH) || e.kind != STREAMING_KEY_DOWN || (e.modifiers & 7) != 7 ||
      (e.code != SDL_SCANCODE_O && e.code != SDL_SCANCODE_S)) return;
  SDL_Event key{};
  key.type = SDL_KEYDOWN;
  key.key.state = SDL_PRESSED;
  key.key.keysym.scancode = static_cast<SDL_Scancode>(e.code);
  key.key.keysym.sym = e.code == SDL_SCANCODE_O ? SDLK_o : SDLK_s;
  key.key.keysym.mod = KMOD_LCTRL | KMOD_LSHIFT | KMOD_LALT;
  SDL_PushEvent(&key);
  SDL_FlushEvent(SDL_KEYDOWN);
}
#endif

// A pure mapper receives the same host-selected focused event on a
// noninteractive station. Only private SDL event watchers need a queue.
template <typename Event, typename Report>
bool mapping(Worker &w, Reader &in, Bytes &out,
             int32_t (*map)(void *, const Event *, Report *, uint32_t)) {
  uint32_t capacity;
  Event event;
  Report reports[16]{};
  if (!map || !in.read(event) || !in.read(capacity) || capacity > 16 || in.left()) return false;
#ifndef STREAMING_MEDIA_HEADLESS
  if constexpr (std::is_same_v<Event, StreamingFocusedEventV1>) shortcut(event.base);
  else shortcut(event);
#endif
  auto n = map(w.context, &event, reports, capacity);
  if (n > int32_t(capacity)) return false;
  append(out, n);
  if (n > 0) append(out, reports, sizeof(Report) * n);
  return true;
}

bool map_pads(Worker &w, Reader &in, Bytes &out) {
  uint32_t n;
  StreamingPadSnapshotV1 samples[pad_limit]{};
  StreamingPadV1 states[pad_limit]{};
  if (!in.read(n) || n > pad_limit || !in.read(samples, sizeof(*samples) * n) || in.left()) return false;
  const auto *t = reinterpret_cast<const StreamingPadSnapshotSourceV1 *>(w.api);
  if (t->map(w.context, samples, states, n) != 0) return false;
  append(out, states, sizeof(*states) * n);
  return true;
}

bool pad_effect(Worker &w, Reader &in, Bytes &out) {
  uint32_t token;
  uint8_t slot;
  StreamingFeedbackV1 effect{};
  if (!in.read(token) || !token || !in.read(slot) || slot >= pad_limit ||
      !in.read(&effect, offsetof(StreamingFeedbackV1, data)) || in.left() || effect.bytes) return false;
  const auto *t = reinterpret_cast<const StreamingPadSnapshotSourceV1 *>(w.api);
  append(out, t->feedback_at(w.context, token, slot, &effect));
  return true;
}

#ifndef STREAMING_MEDIA_HEADLESS
bool surface(Worker &w, Reader &in, Bytes &out) {
  uint8_t index;
  StreamingSurfaceV1 result{};
  if (!in.read(index) || !index || in.left()) return false;
  auto read = reinterpret_cast<const StreamingPadSourceV2 *>(w.api)->surface;
  const int32_t status = read(w.context, index, &result);
  append(out, status);
  if (status == 1) append(out, result);
  return true;
}

bool attributes(Worker &w, Reader &in, Bytes &out) {
  uint32_t capacity;
  uint8_t result[256]{};
  if (!in.read(capacity) || !capacity || capacity > sizeof(result) || in.left()) return false;
  auto read = reinterpret_cast<const StreamingPadSourceV2 *>(w.api)->attributes;
  if (read(w.context, 0, result, capacity) != int32_t(capacity)) return false;
  append(out, result, capacity);
  return true;
}

bool payload(Worker &w, Reader &in) {
  uint32_t kind, sequence;
  data::View view;
  if (!in.read(kind) || !in.read(sequence) || !view.decode(in) || in.left() ||
      (kind != STREAMING_WAVEFORM && kind != STREAMING_DEVICE_REPORT)) return false;
  auto send = reinterpret_cast<const StreamingPadSourceExV2 *>(w.api)->payload;
  send(w.context, kind, sequence, &view.view);
  return true;
}

bool controllers(Worker &w, Reader &in, Bytes &out) {
  Snapshot snapshot;
  uint32_t capacity;
  if (!in.read(capacity) || capacity > pad_limit || !in.read(snapshot) || in.left() ||
      !virtual_apply(w.extra, snapshot, !w.pad_telemetry)) return false;
  if (w.pad_telemetry) {
    if (!snapshot.generation || snapshot.generation < w.pad_telemetry_generation) {
      w.pad_telemetry(w.context, nullptr, 0);
      return false;
    }
    w.pad_telemetry_generation = snapshot.generation;
    StreamingPadSnapshotV1 approved[pad_limit]{};
    const uint32_t count = approved_telemetry(snapshot, approved);
    // Withdrawal and focus loss are explicit empty updates so a provider
    // cannot keep using a previously approved sample.
    w.pad_telemetry(w.context, approved, count);
  }
  PadPoll p{};
  const int32_t n = w.api->controllers(w.context, p.pads, capacity);
  if (n < 0 || uint32_t(n) > capacity) return false;
  p.count = uint32_t(n);
  if (n && (w.api->capabilities & STREAMING_CONTROLLER_BATTERY)) {
    auto read = reinterpret_cast<const StreamingControllerMediaV1 *>(w.api)->battery;
    p.state[0] = 255;
    p.percent[0] = 254;
    int code = read(w.context, p.state, p.percent);
    p.battery[0] = code == 1 || code == 0 ? code : -1;
  }
  if (n && (w.api->capabilities & STREAMING_ROLE_V2)) {
    const auto *t = reinterpret_cast<const StreamingPadSourceV2 *>(w.api);
    for (int i = 1; t->attached && i < n; ++i) {
      const int attached = t->attached(w.context, i);
      if (attached != 0 && attached != 1) return false;
      p.attached[i] = attached;
      if (attached && t->battery_at) {
        p.state[i] = 255;
        p.percent[i] = 254;
        const int code = t->battery_at(w.context, i, p.state + i, p.percent + i);
        p.battery[i] = code == 1 || code == 0 ? code : -1;
      }
    }
    if (t->details) p.has_details = t->details(w.context, &p.details);
  }
  append(out, p);
  return true;
}

bool feedback(Worker &w, Reader &in, Bytes &out) {
  StreamingFeedbackV1 effect{};
  if (!in.read(&effect, offsetof(StreamingFeedbackV1, data)) || effect.bytes > sizeof(effect.data) ||
      !in.read(effect.data, effect.bytes) || in.left()) return false;
  auto send = reinterpret_cast<const StreamingPadSourceV2 *>(w.api)->feedback;
  send(w.context, &effect);
  Feedback reply;
  virtual_feedback(w.extra, reply);
  append(out, reply);
  return true;
}
#endif

template <typename T>
bool observe(Worker &w, Reader &in, void (*cb)(void *, const T *)) {
  T value;
  if (!cb || !in.read(value) || in.left()) return false;
  cb(w.context, &value);
  return true;
}

bool sample(Worker &w, uint32_t op, Reader &in, Bytes &out) {
  const auto *t = reinterpret_cast<const StreamingSessionHooksV1 *>(w.api);
  switch (op) {
    case Block: return observe(w, in, t->block);
    case Arrival: {
      StreamingArrivalV1 arrival;
      if (!in.read(arrival) || (in.left() && in.left() != arrival.bytes)) return false;
      const auto *bytes = in.left() ? in.take(in.left()) : nullptr;
      t->arrival(w.context, &arrival, bytes);
      return true;
    }
    case Decoded: return observe(w, in, t->decoded);
    case Presentation: return observe(w, in, t->presentation);
    case Clock: return observe(w, in, t->clock);
    case Counters: return observe(w, in, reinterpret_cast<const StreamingSessionHooksExV1 *>(t)->counters);
    case Gap: {
      uint64_t value;
      if (!in.read(value) || in.left()) return false;
      t->gap(w.context, value);
      return true;
    }
    case Connected: case Prepare: {
      const auto n = in.left();
      if (n > context_limit) return false;
      const auto *bytes = in.take(n);
      if (op == Connected) t->connected(w.context, bytes, n);
      else append(out, reinterpret_cast<const StreamingSessionHooksExV1 *>(t)->prepare(w.context, bytes, n));
      return true;
    }
    case Message: {
      uint32_t id;
      if (!in.read(id) || in.left() > 65500) return false;
      const auto n = in.left();
      t->message(w.context, id, in.take(n), n);
      return true;
    }
    case Poll: {
      uint64_t now;
      uint32_t capacity;
      if (!in.read(now) || !in.read(capacity) || in.left() || capacity > proposal_limit) return false;
      // The callback borrows this worker's private scratch, not host memory.
      thread_local Bytes bytes;
      if (capacity > bytes.size()) bytes.resize(capacity);
      StreamingProposalV1 proposal{};
      const auto kind = t->poll(w.context, now, &proposal, bytes.data(), capacity);
      if (kind == STREAMING_HOOK_IDLE) { append(out, kind); return true; }
      if (proposal.length > capacity || (kind != STREAMING_HOOK_MESSAGE &&
          kind != STREAMING_HOOK_REQUEST && kind != STREAMING_HOOK_VIEWER &&
          kind != STREAMING_HOOK_PEER)) {
        t->result(w.context, proposal.tag, 0, nullptr, 0);
        append(out, int32_t(STREAMING_HOOK_IDLE));
        return true;
      }
      append(out, kind);
      append(out, proposal);
      append(out, bytes.data(), proposal.length);
      return true;
    }
    case Result: {
      uint32_t tag;
      int32_t accepted;
      if (!in.read(tag) || !in.read(accepted) || in.left() > context_limit) return false;
      const auto n = in.left();
      t->result(w.context, tag, accepted, in.take(n), n);
      return true;
    }
    default: return false;
  }
}
}  // namespace

uint64_t input_callbacks(const StreamingMediaV1 *api) {
  using namespace input;
  if (!strcmp(api->contract, "desktop-input/1")) {
    if (!api->reset) return 0;
    const auto caps = api->capabilities & ~STREAMING_LOCAL_FEEDBACK_SOURCE;
    if (!caps && api->desktop) return bit(Desktop);
    if (caps == STREAMING_EXTENDED_ROLE && api->size >= sizeof(StreamingMapperV1) &&
        reinterpret_cast<const StreamingMapperV1 *>(api)->map) return bit(Map);
  }
  if (!strcmp(api->contract, "controller-source/1")) return controller_mask(api);
  if (!strcmp(api->contract, "session-hooks/1")) return hooks_mask(api);
  return 0;
}

bool input_open(Worker &w, StreamingOpenV1 &info) {
#ifdef STREAMING_MEDIA_HEADLESS
  if (!input_callbacks(w.api)) return false;
  w.context = w.api->open(&info);
  return w.context != nullptr;
#else
  const bool desktop = !strcmp(w.api->contract, "desktop-input/1");
  if (desktop && SDL_InitSubSystem(SDL_INIT_EVENTS) != 0) return false;
#ifdef _WIN32
  // Keep normal SDL enumeration limited to our virtual mirrors even on
  // Windows installations that expose XInput inside AppContainer.
  if (!strcmp(w.api->contract, "controller-source/1")) {
    for (auto hint : {"SDL_XINPUT_ENABLED", "SDL_DIRECTINPUT_ENABLED", "SDL_JOYSTICK_HIDAPI",
                      "SDL_JOYSTICK_RAWINPUT", "SDL_JOYSTICK_WGI"})
      SDL_SetHintWithPriority(hint, "0", SDL_HINT_OVERRIDE);
  }
#endif
  w.context = w.api->open(&info);
  if (!w.context) {
    if (desktop) SDL_QuitSubSystem(SDL_INIT_EVENTS);
    return false;
  }
  if (!strcmp(w.api->contract, "controller-source/1") && w.api->capabilities != STREAMING_PAD_SNAPSHOT) {
    w.extra = virtual_open();
    if (!w.extra) {
      w.api->close(w.context);
      w.context = nullptr;
      return false;
    }
  }
  return true;
#endif
}

void input_close(Worker &w) {
  if (w.context) {
    w.api->close(w.context);
    w.context = nullptr;
#ifndef STREAMING_MEDIA_HEADLESS
    if (!strcmp(w.api->contract, "desktop-input/1")) SDL_QuitSubSystem(SDL_INIT_EVENTS);
#endif
  }
#ifndef STREAMING_MEDIA_HEADLESS
  if (w.extra) virtual_close(w.extra);
#endif
  w.extra = nullptr;
}

bool input_reset(Worker &w) {
  if (w.api->reset) w.api->reset(w.context);
  return true;
}

bool input_call(Worker &w, uint32_t op, Reader &in, Bytes &out) {
  using namespace input;
  if (op >= 64 || !(input_callbacks(w.api) & (uint64_t{1} << op))) return false;
  switch (op) {
    case PadMap: return map_pads(w, in, out);
    case PadEffect: return pad_effect(w, in, out);
    case Desktop: return mapping(w, in, out, w.api->desktop);
    case Map: return mapping(w, in, out, reinterpret_cast<const StreamingMapperV1 *>(w.api)->map);
#ifndef STREAMING_MEDIA_HEADLESS
    case Controllers: return controllers(w, in, out);
    case Surface: return surface(w, in, out);
    case Attributes: return attributes(w, in, out);
    case Payload: return payload(w, in);
    case Rumble: return feedback(w, in, out);
#endif
    default: return sample(w, op, in, out);
  }
}
}  // namespace external
