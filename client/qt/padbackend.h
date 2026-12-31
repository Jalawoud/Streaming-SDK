#pragma once

#include "padrouter.h"
#include <QRegularExpression>
#ifdef LAUNCHER_SDL_GAMEPAD
#include <SDL3/SDL.h>
#endif
#ifdef Q_OS_WIN
#include <windows.h>
#include <Xinput.h>
#endif

namespace StreamingQt::LauncherInput {
#ifdef LAUNCHER_SDL_GAMEPAD
inline const char *sdlFamily(SDL_GamepadType type) {
  switch (type) {
  case SDL_GAMEPAD_TYPE_PS3:
  case SDL_GAMEPAD_TYPE_PS4:
  case SDL_GAMEPAD_TYPE_PS5:
    return "playstation";
  case SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_PRO:
  case SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_LEFT:
  case SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT:
  case SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR:
#if SDL_VERSION_ATLEAST(3, 4, 0)
  case SDL_GAMEPAD_TYPE_GAMECUBE:
#endif
    return "nintendo";
  case SDL_GAMEPAD_TYPE_XBOX360:
  case SDL_GAMEPAD_TYPE_XBOXONE:
    return "xbox";
  default:
    return "standard";
  }
}
#endif

// Turn a deliberate left-stick tilt into one D-pad press until released.
inline unsigned stickDirection(int x, int y, unsigned held) {
  const int engage = 18000, release = 10000;
  if ((held == bit(Left) && x < -release) || (held == bit(Right) && x > release) ||
      (held == bit(Up) && y < -release) || (held == bit(Down) && y > release)) return held;
  if (qMax(qAbs(x), qAbs(y)) < engage) return 0;
  return qAbs(x) >= qAbs(y) ? bit(x < 0 ? Left : Right) : bit(y < 0 ? Up : Down);
}

// Local to the trusted launcher. Never include these in a Sample, a scene
// message or the launcher-input/1 ABI. A reopen invalidates the attachment.
struct PadInfo {
  unsigned id = 0;
  quint64 attachment = 0;
  QString name, power, details;
  bool identify = false;
};
enum class LocalShortcut { Inactive, Controllers, Tools };

// Launcher-only adapter. It neither owns nor injects playback input.
namespace Bundled {
class Source {
public:
  Source(const Source &) = delete;
  Source &operator=(const Source &) = delete;
#ifndef LAUNCHER_SDL_GAMEPAD
  Source() = default;
#else
  Source() { startGamepads(); }
  ~Source() { releaseForPlayback(); }
private:
  void startGamepads() {
    sdl = SDL_InitSubSystem(SDL_INIT_GAMEPAD);
    restartPending = false;
    if (sdl) {
      restoreEvents = SDL_GamepadEventsEnabled();
      SDL_SetGamepadEventsEnabled(false);
    }
  }
public:
#endif
  // Drop SDL's device backends too. The viewer runs in another process
  // and can take ownership of the same hardware while we're hidden.
  void releaseForPlayback() {
    suspend();
#ifdef LAUNCHER_SDL_GAMEPAD
    if (sdl) {
      SDL_SetGamepadEventsEnabled(restoreEvents);
      SDL_QuitSubSystem(SDL_INIT_GAMEPAD);
    }
    sdl = false;
    restartPending = true;
#endif
  }
  void suspend() {
    sticks.clear();
#ifdef LAUNCHER_SDL_GAMEPAD
    stopIdentify();
    for (const auto &device : std::as_const(pads))
      SDL_CloseGamepad(device.pad);
    pads.clear();
#endif
  }

#ifdef LAUNCHER_SDL_GAMEPAD
  bool inspectorAvailable() const { return sdl; }

  LocalShortcut shortcut(unsigned id) const {
    const auto it = pads.constFind(id);
    return it == pads.cend() ? LocalShortcut::Inactive : it->pressed;
  }

  PadInfo info(unsigned id) const {
    const auto it = pads.constFind(id);
    if (it == pads.cend() || !SDL_GamepadConnected(it->pad)) return {};
    auto *pad = it->pad;
    static const QRegularExpression unsafe(R"([^\p{L}\p{N}\p{M} ._()+-])");
    const auto *raw = SDL_GetGamepadName(pad);
    QString name = raw ? QString::fromUtf8(raw).left(60).remove(unsafe).simplified() : QString{};
    const auto tr = [](const char *s) { return QCoreApplication::translate("PadDevices", s); };
    int percent = -1;
    const auto state = SDL_GetGamepadPowerInfo(pad, &percent);
    QString power;
    switch (state) {
    case SDL_POWERSTATE_NO_BATTERY: power = tr("No battery"); break;
    case SDL_POWERSTATE_CHARGING: power = tr("Charging"); break;
    case SDL_POWERSTATE_CHARGED: power = tr("Charged"); break;
    case SDL_POWERSTATE_ON_BATTERY: power = tr("On battery"); break;
    default: power = tr("Battery unknown"); break;
    }
    if ((state == SDL_POWERSTATE_ON_BATTERY || state == SDL_POWERSTATE_CHARGING ||
         state == SDL_POWERSTATE_CHARGED) && percent >= 0 && percent <= 100)
      power += tr(" %1%").arg(percent);
    QStringList parts;
    switch (SDL_GetGamepadConnectionState(pad)) {
    case SDL_JOYSTICK_CONNECTION_WIRED: parts << tr("Wired"); break;
    case SDL_JOYSTICK_CONNECTION_WIRELESS: parts << tr("Wireless"); break;
    default: break;
    }
    if (SDL_GetGamepadVendor(pad) || SDL_GetGamepadProduct(pad))
      parts << QStringLiteral("VID %1  PID %2")
                   .arg(SDL_GetGamepadVendor(pad), 4, 16, QLatin1Char('0'))
                   .arg(SDL_GetGamepadProduct(pad), 4, 16, QLatin1Char('0')).toUpper();
    return {id, it->attachment, name, power, parts.join(QStringLiteral(" \u00b7 ")),
            SDL_GetBooleanProperty(SDL_GetGamepadProperties(pad), SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN, false)};
  }

  bool identify(const PadInfo &requested) {
    const auto device = pads.value(requested.id);
    if (!device.pad || !requested.identify || requested.attachment != device.attachment ||
        !SDL_GamepadConnected(device.pad)) return false;
    stopIdentify();
    if (!SDL_RumbleGamepad(device.pad, 0x4000, 0x4000, 200)) return false;
    vibrating = device.pad;
    return true;
  }
  void stopIdentify() {
    if (vibrating) SDL_RumbleGamepad(std::exchange(vibrating, nullptr), 0, 0, 0);
  }
#else
  bool inspectorAvailable() const { return false; }
  LocalShortcut shortcut(unsigned) const { return LocalShortcut::Inactive; }
  PadInfo info(unsigned) const { return {}; }
  bool identify(const PadInfo &) { return false; }
  void stopIdentify() {}
#endif

  QVector<Sample> samples() {
#ifdef LAUNCHER_SDL_GAMEPAD
    if (restartPending)
      startGamepads();
    if (sdl) {
      // Use one enumeration backend, so an Xbox pad seen by both APIs cannot
      // emit the same action twice. SDL reports face buttons by position.
      SDL_UpdateGamepads();
      int count = 0;
      auto ids = SDL_GetGamepads(&count);
      QVector<Sample> result;
      for (int i = 0; i < count; ++i) {
        auto id = ids[i];
        auto pad = pads.value(id).pad;
        const bool opened = !pad;
        if (!pad) {
          pad = SDL_OpenGamepad(id);
          if (!pad)
            continue;
          pads.insert(id, {pad, ++generation});
        }
        auto &device = pads[id];
        const bool pair = SDL_GetGamepadButton(pad, SDL_GAMEPAD_BUTTON_START) &&
                          SDL_GetGamepadButton(pad, SDL_GAMEPAD_BUTTON_BACK);
        const bool west = pair && SDL_GetGamepadButton(pad, SDL_GAMEPAD_BUTTON_WEST);
        const bool north = pair && SDL_GetGamepadButton(pad, SDL_GAMEPAD_BUTTON_NORTH);
        const bool chord = west || north;
        // A held or ambiguous combination cannot switch to a different
        // trusted window when one of the face buttons is released.
        device.pressed = LocalShortcut::Inactive;
        if (!opened && !device.held && west != north)
          device.pressed = west ? LocalShortcut::Controllers : LocalShortcut::Tools;
        device.held = chord;
        constexpr SDL_GamepadButton buttons[] = {
            SDL_GAMEPAD_BUTTON_SOUTH, SDL_GAMEPAD_BUTTON_EAST,
            SDL_GAMEPAD_BUTTON_WEST, SDL_GAMEPAD_BUTTON_NORTH,
            SDL_GAMEPAD_BUTTON_DPAD_UP, SDL_GAMEPAD_BUTTON_DPAD_DOWN,
            SDL_GAMEPAD_BUTTON_DPAD_LEFT, SDL_GAMEPAD_BUTTON_DPAD_RIGHT,
            SDL_GAMEPAD_BUTTON_LEFT_SHOULDER, SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER};
        unsigned mask = 0;
        for (unsigned j = 0; j < Count; ++j)
          if (SDL_GetGamepadButton(pad, buttons[j]))
            mask |= 1u << j;
        sticks[id] = stickDirection(SDL_GetGamepadAxis(pad, SDL_GAMEPAD_AXIS_LEFTX),
                                    SDL_GetGamepadAxis(pad, SDL_GAMEPAD_AXIS_LEFTY), sticks.value(id));
        mask |= sticks[id];
        result.append({id, sdlFamily(SDL_GetGamepadType(pad)), mask});
      }
      SDL_free(ids);
      for (auto it = pads.begin(); it != pads.end();) {
        if (!SDL_GamepadConnected(it->pad)) {
          if (it->pad == vibrating) stopIdentify();
          SDL_CloseGamepad(it->pad);
          sticks.remove(it.key());
          it = pads.erase(it);
        } else {
          ++it;
        }
      }
      return result;
    }
#endif
    QVector<Sample> result;
#ifdef Q_OS_WIN
    constexpr WORD buttons[] = {
        XINPUT_GAMEPAD_A, XINPUT_GAMEPAD_B, XINPUT_GAMEPAD_X, XINPUT_GAMEPAD_Y,
        XINPUT_GAMEPAD_DPAD_UP, XINPUT_GAMEPAD_DPAD_DOWN, XINPUT_GAMEPAD_DPAD_LEFT,
        XINPUT_GAMEPAD_DPAD_RIGHT, XINPUT_GAMEPAD_LEFT_SHOULDER, XINPUT_GAMEPAD_RIGHT_SHOULDER};
    for (DWORD i = 0; i < XUSER_MAX_COUNT; ++i) {
      XINPUT_STATE state{};
      if (XInputGetState(i, &state) != ERROR_SUCCESS) {
        sticks.remove(i);
        continue;
      }
      unsigned mask = 0;
      for (unsigned j = 0; j < Count; ++j)
        if (state.Gamepad.wButtons & buttons[j])
          mask |= 1u << j;
      sticks[i] = stickDirection(state.Gamepad.sThumbLX, -int(state.Gamepad.sThumbLY), sticks.value(i));
      mask |= sticks[i];
      result.append({unsigned(i), "xbox", mask});
    }
#endif
    return result;
  }

private:
  QHash<unsigned, unsigned> sticks;
#ifdef LAUNCHER_SDL_GAMEPAD
  bool sdl = false, restartPending = false, restoreEvents = false;
  struct Device {
    SDL_Gamepad *pad = nullptr;
    quint64 attachment = 0;
    bool held = false;
    LocalShortcut pressed = LocalShortcut::Inactive;
  };
  quint64 generation = 0;
  SDL_Gamepad *vibrating = nullptr;
  QHash<SDL_JoystickID, Device> pads;
#endif
};
inline const StreamingLauncherInputV1 *api() {
  static const StreamingLauncherInputV1 table = {
      1, sizeof(StreamingLauncherInputV1),
      []() -> void * {
        try { return new Source; } catch (...) { return nullptr; }
      },
      [](void *context, StreamingPadReport report, void *user) -> int32_t {
        try {
          for (const auto &sample : static_cast<Source *>(context)->samples())
            report(user, sample.id, familyCode(sample.family), sample.buttons);
          return 1;
        } catch (...) {
          return 0;
        }
      },
      [](void *context, uint32_t playback) {
        auto *source = static_cast<Source *>(context);
        if (playback) source->releaseForPlayback();
        else source->suspend();
      },
      [](void *context) { delete static_cast<Source *>(context); },
      defaultAction};
  return &table;
}
} // namespace Bundled
} // namespace StreamingQt::LauncherInput
