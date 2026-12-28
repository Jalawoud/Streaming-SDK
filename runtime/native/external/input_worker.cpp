#include "input_wire.h"
#include "input_sdl.h"
#include <SDL.h>

namespace external {
namespace {
using namespace input;

uint64_t controller_mask(const StreamingMediaV1 *api) {
  if (!api->controllers || (api->capabilities & ~(STREAMING_CONTROLLER_BATTERY | STREAMING_ROLE_V2))) return 0;
  uint64_t mask = bit(Controllers);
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
    if (t->feedback) mask |= bit(Rumble);
    if (t->attached) mask |= bit(Attached);
    if (t->battery_at) mask |= bit(BatteryAt);
  }
  return mask;
}

uint64_t hooks_mask(const StreamingMediaV1 *api) {
  if (api->size < sizeof(StreamingSessionHooksV1) || (api->capabilities & ~STREAMING_EXTENDED_FACTS)) return 0;
  const auto *t = reinterpret_cast<const StreamingSessionHooksV1 *>(api);
  if (!!t->poll != !!t->result) return 0;
  uint64_t mask = 0;
  if (t->block) mask |= bit(Block);
  if (t->arrival) mask |= bit(Arrival);
  if (t->decoded) mask |= bit(Decoded);
  if (t->presentation) mask |= bit(Presentation);
  if (t->clock) mask |= bit(Clock);
  if (t->gap) mask |= bit(Gap);
  if (t->poll) mask |= bit(Poll);
  if (api->capabilities & STREAMING_EXTENDED_FACTS) {
    if (api->size < sizeof(StreamingSessionHooksExV1)) return 0;
    if (reinterpret_cast<const StreamingSessionHooksExV1 *>(api)->counters) mask |= bit(Counters);
  }
  return mask;
}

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

template <typename Event, typename Report>
bool mapping(Worker &w, Reader &in, Bytes &out,
             int32_t (*map)(void *, const Event *, Report *, uint32_t)) {
  uint32_t capacity;
  Event event;
  Report reports[16]{};
  if (!map || !in.read(event) || !in.read(capacity) || capacity > 16 || in.left()) return false;
  if constexpr (std::is_same_v<Event, StreamingFocusedEventV1>) shortcut(event.base);
  else shortcut(event);
  auto n = map(w.context, &event, reports, capacity);
  if (n > int32_t(capacity)) return false;
  append(out, n);
  if (n > 0) append(out, reports, sizeof(Report) * n);
  return true;
}

bool controllers(Worker &w, Reader &in, Bytes &out) {
  Snapshot snapshot;
  uint32_t capacity;
  if (!in.read(capacity) || capacity > pad_limit || !in.read(snapshot) || in.left() ||
      !virtual_apply(w.extra, snapshot)) return false;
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
  if (!in.read(&effect, offsetof(StreamingFeedbackV1, data)) || in.left() || effect.bytes) return false;
  auto send = reinterpret_cast<const StreamingPadSourceV2 *>(w.api)->feedback;
  send(w.context, &effect);
  Feedback reply;
  virtual_feedback(w.extra, reply);
  append(out, reply);
  return true;
}

template <typename T>
bool observe(Worker &w, Reader &in, void (*cb)(void *, const T *)) {
  T value;
  if (!cb || !in.read(value) || in.left()) return false;
  cb(w.context, &value);
  return true;
}

bool sample(Worker &w, uint32_t op, Reader &in) {
  const auto *t = reinterpret_cast<const StreamingSessionHooksV1 *>(w.api);
  switch (op) {
    case Block: return observe(w, in, t->block);
    case Arrival: {
      StreamingArrivalV1 arrival;
      if (!in.read(arrival) || in.left()) return false;
      t->arrival(w.context, &arrival, nullptr);
      return true;
    }
    case Decoded: return observe(w, in, t->decoded);
    case Presentation: return observe(w, in, t->presentation);
    case Clock: return observe(w, in, t->clock);
    case Counters: return observe(w, in, reinterpret_cast<const StreamingSessionHooksExV1 *>(t)->counters);
    case Gap: case Poll: {
      uint64_t value;
      if (!in.read(value) || in.left()) return false;
      if (op == Gap) {
        t->gap(w.context, value);
      } else {
        // A metrics subscriber can poll, but can't initiate network actions.
        StreamingProposalV1 proposal{};
        uint8_t unused = 0;
        if (t->poll(w.context, value, &proposal, &unused, 0) != STREAMING_HOOK_IDLE)
          t->result(w.context, proposal.tag, 0, nullptr, 0);
      }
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
    if (api->capabilities == 0 && api->desktop) return bit(Desktop);
    if (api->capabilities == STREAMING_EXTENDED_ROLE && api->size >= sizeof(StreamingMapperV1) &&
        reinterpret_cast<const StreamingMapperV1 *>(api)->map) return bit(Map);
  }
  if (!strcmp(api->contract, "controller-source/1")) return controller_mask(api);
  if (!strcmp(api->contract, "session-hooks/1")) return hooks_mask(api);
  return 0;
}

bool input_open(Worker &w, StreamingOpenV1 &info) {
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
  if (!strcmp(w.api->contract, "controller-source/1")) {
    w.extra = virtual_open();
    if (!w.extra) {
      w.api->close(w.context);
      w.context = nullptr;
      return false;
    }
  }
  return true;
}

void input_close(Worker &w) {
  if (w.context) {
    w.api->close(w.context);
    w.context = nullptr;
    if (!strcmp(w.api->contract, "desktop-input/1")) SDL_QuitSubSystem(SDL_INIT_EVENTS);
  }
  if (w.extra) virtual_close(w.extra);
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
    case Desktop: return mapping(w, in, out, w.api->desktop);
    case Map: return mapping(w, in, out, reinterpret_cast<const StreamingMapperV1 *>(w.api)->map);
    case Controllers: return controllers(w, in, out);
    case Rumble: return feedback(w, in, out);
    default: return sample(w, op, in);
  }
}
}  // namespace external
