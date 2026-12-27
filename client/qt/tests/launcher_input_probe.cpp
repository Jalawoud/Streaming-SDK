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

int main(int argc, char **argv) {
  QGuiApplication app(argc, argv);
  if (argc != 3) return 1;
  Probe window;
  PadDevices devices(app.arguments().at(1));
  const auto mode = app.arguments().at(2);
  if (mode == "bundled") return devices.action() == defaultAction ? 0 : 2;
  if (devices.action() == defaultAction) return 3;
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
