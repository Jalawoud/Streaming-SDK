#include <qt/paddevices.h>
#include <QGuiApplication>

using namespace StreamingQt::LauncherInput;

class Probe : public QWindow {
  Q_OBJECT
public:
  QStringList actions;
  Q_INVOKABLE QVariant routePadButton(QVariant family, QVariant button) {
    actions.append(family.toString() + "/" + button.toString());
    return 0;
  }
};

#ifdef LAUNCHER_SDL_GAMEPAD
static int inspector() {
  int pulses = 0, stops = 0;
  struct Motors { int &pulses, &stops; } motors{pulses, stops};
  PadDevices devices;
  SDL_VirtualJoystickDesc desc;
  SDL_INIT_INTERFACE(&desc);
  desc.type = SDL_JOYSTICK_TYPE_GAMEPAD;
  desc.name = "Display\xE2\x80\xAE pad\n1";
  desc.vendor_id = 0xabcd;
  desc.product_id = 0x1234;
  desc.nbuttons = 5;
  desc.button_mask = (1u << SDL_GAMEPAD_BUTTON_SOUTH) | (1u << SDL_GAMEPAD_BUTTON_WEST) |
                     (1u << SDL_GAMEPAD_BUTTON_NORTH) |
                     (1u << SDL_GAMEPAD_BUTTON_BACK) | (1u << SDL_GAMEPAD_BUTTON_START);
  desc.userdata = &motors;
  desc.Rumble = [](void *data, Uint16 low, Uint16 high) {
    auto *m = static_cast<Motors *>(data);
    if (low && high) ++m->pulses;
    else if (!low && !high) ++m->stops;
    else return false;
    return true;
  };
  const auto id = SDL_AttachVirtualJoystick(&desc);
  if (!id || !devices.inspectorAvailable()) return 11;
  auto sample = [&] {
    QVector<Sample> filtered;
    for (const auto &s : devices.samples()) if (s.id == id) filtered.append(s);
    return filtered;
  };
  auto visible = sample();
  const auto first = devices.inspect(visible).value(0);
  if (first.id != id || !first.attachment || !first.identify || first.name != "Display pad1" ||
      first.power.isEmpty() || !first.details.contains("VID ABCD  PID 1234") ||
      !devices.inspect({}).isEmpty()) return 12;
  auto *pad = SDL_GetGamepadFromID(id);
  auto *joy = SDL_GetGamepadJoystick(pad);
  if (!joy || !SDL_SetJoystickVirtualButton(joy, 1, true) ||
      !SDL_SetJoystickVirtualButton(joy, 3, true) ||
      !SDL_SetJoystickVirtualButton(joy, 4, true)) return 13;
  visible = sample();
  if (!devices.inspectorPressed(visible) || devices.inspectorPressed({}) ||
      devices.inspectorPressed(sample())) return 14;
  const auto inactive = LocalShortcut::Inactive;
  // Hold both, drop one, then release the chord. Only a new press may
  // open a local window. A filtered-out pad never authorizes a shortcut.
  if (!SDL_SetJoystickVirtualButton(joy, 2, true) || devices.localShortcut(sample()) != inactive ||
      !SDL_SetJoystickVirtualButton(joy, 1, false) || devices.localShortcut(sample()) != inactive ||
      !SDL_SetJoystickVirtualButton(joy, 2, false) || devices.localShortcut(sample()) != inactive ||
      !SDL_SetJoystickVirtualButton(joy, 2, true)) return 21;
  visible = sample();
  if (devices.localShortcut(visible) != LocalShortcut::Tools || devices.inspectorPressed(visible) ||
      devices.localShortcut({}) != inactive || devices.localShortcut(sample()) != inactive) return 22;
  if (!SDL_SetJoystickVirtualButton(joy, 2, false) || devices.localShortcut(sample()) != inactive ||
      !SDL_SetJoystickVirtualButton(joy, 1, true) || !SDL_SetJoystickVirtualButton(joy, 2, true) ||
      devices.localShortcut(sample()) != inactive || !SDL_SetJoystickVirtualButton(joy, 1, false) ||
      devices.localShortcut(sample()) != inactive) return 23;
  if (devices.identify(first, {}) || pulses || !devices.identify(first, visible) || pulses != 1) return 15;
  devices.suspend();
  if (!stops || devices.identify(first, visible)) return 16;
  visible = sample();
  const auto again = devices.inspect(visible).value(0);
  if (devices.localShortcut(visible) != inactive || again.id != id || !again.attachment ||
      again.attachment == first.attachment || devices.identify(first, visible) ||
      !devices.identify(again, visible) || pulses != 2) return 17;
  devices.stopIdentify();
  if (stops < 2 || !SDL_DetachVirtualJoystick(id) || devices.identify(again, visible) ||
      !sample().isEmpty() || !devices.inspect(visible).isEmpty()) return 18;
  devices.releaseForPlayback();
  if (devices.inspectorAvailable() || devices.identify(again, visible)) return 19;
  qInfo("Passed private inspection, filtered shortcuts, held and ambiguous chords, identify, suspend, reopen and unplug");
  return 0;
}
#endif

int main(int argc, char **argv) {
  QGuiApplication app(argc, argv);
  if (argc != 3) return 1;
#ifdef LAUNCHER_SDL_GAMEPAD
  if (app.arguments().at(2) == "inspector") return inspector();
#endif
  Probe window;
  PadDevices devices(app.arguments().at(1));
  const auto mode = app.arguments().at(2);
  if (mode == "bundled") return devices.action() == defaultAction ? 0 : 2;
  if (devices.action() == defaultAction) return 3;
  if (devices.inspectorAvailable() || !devices.inspect({{1, "xbox", 0}}).isEmpty() ||
      devices.localShortcut({{1, "xbox", 0}}) != LocalShortcut::Inactive) return 20;
  if (mode == "poll-error") {
    if (!devices.samples().isEmpty()) return 4;
    return devices.action() == defaultAction ? 0 : 5;
  }
  if (mode == "production") {
    devices.releaseForPlayback();
#ifdef LAUNCHER_SDL_GAMEPAD
    if (SDL_WasInit(SDL_INIT_GAMEPAD)) return 6;
    devices.samples();
    if (!SDL_WasInit(SDL_INIT_GAMEPAD)) return 7;
#endif
    return devices.action() != defaultAction ? 0 : 8;
  }
  if (mode != "fixture") return 9;
  PadRouter router;
  for (int i = 0; i < 2; ++i) {
    for (int frame = 0; frame < 3; ++frame)
      router.update(&window, devices.samples(), true, devices.action());
    devices.releaseForPlayback();
    router.update(&window, {}, false);
  }
  return window.actions == QStringList{"nintendo/east", "nintendo/east"} ? 0 : 10;
}
#include "launcher_input_probe.moc"
