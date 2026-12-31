#pragma once
#include "pacing_provider.h"
#ifdef STREAMING_XCB_DISPLAY
#include <xcb/xcb.h>
#include <xcb/xcbext.h>
#include <cstdlib>
#include <cstring>
#include <memory>

// Only the trusted client talks to X. Use our own server or the primary
// server of the very same Gamescope instance, never a provider-supplied path.
// Setup is synchronous at session open. Frame planning only polls replies.
class PacingDisplay {
  using Server = std::unique_ptr<xcb_connection_t, decltype(&xcb_disconnect)>;
  Server server{nullptr, xcb_disconnect};
  enum Property { Refresh, Vrr, Limiter, Tearing, Count };
  xcb_atom_t atoms[Count]{};
  unsigned requests[Count]{};
  int completed = Count;
  uint64_t asked = 0;
  StreamingPacingDisplayV1 base{}, next{};

  static xcb_atom_t atom(xcb_connection_t *c, const char *name) {
    auto *reply = xcb_intern_atom_reply(c, xcb_intern_atom(c, 0, std::strlen(name), name), nullptr);
    xcb_atom_t id = reply ? reply->atom : xcb_atom_t(XCB_ATOM_NONE);
    std::free(reply);
    return id;
  }

  static xcb_get_property_cookie_t request(xcb_connection_t *c, xcb_atom_t id) {
    auto root = xcb_setup_roots_iterator(xcb_get_setup(c)).data->root;
    return xcb_get_property(c, 0, root, id, XCB_ATOM_CARDINAL, 0, 1);
  }

  static bool read(xcb_get_property_reply_t *reply, uint32_t &value) {
    if (!reply || reply->type != XCB_ATOM_CARDINAL || reply->format != 32 ||
        reply->value_len != 1 || reply->bytes_after) return false;
    std::memcpy(&value, xcb_get_property_value(reply), sizeof(value));
    return true;
  }

  static bool identify(xcb_connection_t *c, uint32_t &pid, uint32_t &number) {
    if (!c || xcb_connection_has_error(c)) return false;
    auto get = [&](const char *name, uint32_t &value) {
      auto *reply = xcb_get_property_reply(c, request(c, atom(c, name)), nullptr);
      bool valid = read(reply, value);
      std::free(reply);
      return valid;
    };
    return get("GAMESCOPE_PID", pid) && pid && get("GAMESCOPE_XWAYLAND_SERVER_ID", number);
  }

  void apply(int field, uint32_t value) {
    if (field == Refresh && value >= 20 && value <= 1000) next.refresh_hz = value;
    if (field == Vrr && value <= 1) {
      next.flags |= STREAMING_DISPLAY_VRR_KNOWN;
      if (value) next.flags |= STREAMING_DISPLAY_VRR_ACTIVE;
    }
    if (field == Limiter && value) next.flags |= STREAMING_DISPLAY_LIMITED;
    if (field == Tearing && value == 1) next.flags |= STREAMING_DISPLAY_TEARING;
  }

 public:
  bool open(StreamingPacingDisplayV1 initial) {
    base = initial;
    const char *name = std::getenv("GAMESCOPE_WAYLAND_DISPLAY");
    if (!name || !*name) return false;
    server.reset(xcb_connect(nullptr, nullptr));
    uint32_t pid, number;
    if (!identify(server.get(), pid, number)) return false;
    if (number) {
      server.reset(xcb_connect(":0", nullptr));
      uint32_t primary;
      if (!identify(server.get(), primary, number) || pid != primary || number) return false;
    }
    atoms[Refresh] = atom(server.get(), "GAMESCOPE_DISPLAY_REFRESH_RATE_FEEDBACK");
    atoms[Vrr] = atom(server.get(), "GAMESCOPE_VRR_FEEDBACK");
    atoms[Limiter] = atom(server.get(), "GAMESCOPE_LIMITER_FEEDBACK");
    atoms[Tearing] = atom(server.get(), "GAMESCOPE_ALLOW_TEARING");
    return !xcb_connection_has_error(server.get());
  }

  bool poll(uint64_t now, StreamingPacingDisplayV1 &state) {
    if (!server) return false;
    if (xcb_connection_has_error(server.get()) || (completed < Count && now - asked > 1000000)) {
      server.reset();
      state = base;
      return true;
    }
    if (completed == Count) {
      if (asked && now - asked < 250000) return false;
      asked = now;
      completed = 0;
      next = base;
      next.flags |= STREAMING_DISPLAY_GAMESCOPE;
      for (int i = 0; i < Count; ++i) requests[i] = request(server.get(), atoms[i]).sequence;
      xcb_flush(server.get());
      return false;
    }
    while (completed < Count) {
      void *reply = nullptr;
      xcb_generic_error_t *error = nullptr;
      if (!xcb_poll_for_reply(server.get(), requests[completed], &reply, &error)) return false;
      uint32_t value;
      if (!error && read(static_cast<xcb_get_property_reply_t *>(reply), value)) apply(completed, value);
      std::free(reply);
      std::free(error);
      ++completed;
    }
    if (next.flags == state.flags && next.refresh_hz == state.refresh_hz) return false;
    state = next;
    return true;
  }
};
#endif
