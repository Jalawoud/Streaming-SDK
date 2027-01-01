// Linux, Qt 6 + SDL3. Run with a disposable client backend binary as argv[1].
// Uses the same fixed, anonymous-pad profile as input::profile::tests.
#include "../controllerpolicy.h"
#include <QDirIterator>
#include <QElapsedTimer>
#include <QSaveFile>
#include <QTemporaryDir>
#include <QThread>
#include <cassert>
#include <cstdio>

using namespace StreamingQt::LauncherInput;

static unsigned connectPad() {
  SDL_VirtualJoystickDesc desc;
  SDL_INIT_INTERFACE(&desc);
  desc.name = "SDK virtual controller";
  desc.type = SDL_JOYSTICK_TYPE_GAMEPAD;
  desc.vendor_id = 0x054c;
  desc.product_id = 0x0ce6;
  desc.naxes = SDL_GAMEPAD_AXIS_COUNT;
  desc.nbuttons = SDL_GAMEPAD_BUTTON_COUNT;
  return SDL_AttachVirtualJoystick(&desc);
}

int main(int argc, char **argv) {
  QCoreApplication app(argc, argv);
  assert(argc == 2 || (argc == 3 && app.arguments().at(2) == "--saved"));
  const QString backend = app.arguments().at(1);
  if (argc == 3) {
    // The ABI test driver supplies a private, previously saved profile.
    Bundled::Source source;
    assert(source.samples().isEmpty());
    const auto a = connectPad(), b = connectPad();
    assert(a && b && a != b);
    ControllerPolicy policy(backend);
    QElapsedTimer deadline;
    deadline.start();
    while (deadline.elapsed() < 5000) {
      QCoreApplication::processEvents();
      const auto visible = policy.filter(source.samples());
      if (!visible.isEmpty()) {
        assert(visible.size() == 1 && visible.first().id == b);
        assert(SDL_DetachVirtualJoystick(a));
        assert(SDL_DetachVirtualJoystick(b));
        std::puts("Verified the exact SDK-managed profile in Qt after restarting both processes");
        return 0;
      }
      QThread::msleep(2);
    }
    qFatal("Timed out loading the saved controller profile");
  }
  QTemporaryDir dir;
  assert(dir.isValid());
  for (const auto *name : {"HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME"})
    assert(qputenv(name, dir.path().toLocal8Bit()));
  assert(QProcess::execute(backend, {"ui-controllers-v1"}) == 0);
  // The backend chooses its own storage ID inside this fresh private profile.
  QDirIterator layouts(dir.path(), {"controller-layout-v1.json"}, QDir::Files | QDir::NoSymLinks,
                       QDirIterator::Subdirectories);
  assert(layouts.hasNext());
  const auto file = layouts.next();
  assert(!layouts.hasNext() && file.endsWith("/plugins/controller-layout-v1.json"));
  auto save = [&](bool hidden) {
    QSaveFile out(file);
    assert(out.open(QIODevice::WriteOnly));
    assert(out.setPermissions(QFileDevice::ReadOwner | QFileDevice::WriteOwner));
    QByteArray json = R"({"revision":1,"salt":"000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f","controllers":[)";
    json += R"({"id":"819e4d865d8c4391a86da1cd3b4fd19d","visible":)";
    json += hidden ? "false" : "true";
    json += R"(},{"id":"b0a56df4c9f7a38e128e1ee0a6b068f5","visible":true}]})";
    assert(out.write(json) == json.size() && out.commit());
  };
  Bundled::Source source;
  assert(source.samples().isEmpty());
  ControllerTopology topology;
  assert(!topology.changed(source.samples()));
  const auto a = connectPad(), b = connectPad();
  assert(a && b && a != b);
  const auto samples = source.samples();
  assert(samples.size() == 2 && samples[0].id == a && samples[1].id == b);
  assert(topology.changed(samples));
  assert(!topology.changed(source.samples()));
  auto reordered = samples;
  reordered.first().buttons = bit(South);
  std::reverse(reordered.begin(), reordered.end());
  assert(!topology.changed(reordered));
  save(false);
  ControllerPolicy policy(backend);
  auto expect = [&](QList<unsigned> ids) {
    QElapsedTimer deadline;
    deadline.start();
    while (deadline.elapsed() < 5000) {
      QCoreApplication::processEvents();
      QList<unsigned> visible;
      for (const auto &pad : policy.filter(source.samples())) visible << pad.id;
      if (visible == ids) return;
      QThread::msleep(2);
    }
    qFatal("Timed out waiting for the trusted controller layout");
  };
  expect({b, a});
  save(true);
  policy.refresh();
  expect({a});
  ControllerPolicy restarted(backend);
  QElapsedTimer deadline;
  deadline.start();
  while (restarted.filter(samples).isEmpty() && deadline.elapsed() < 5000) {
    QCoreApplication::processEvents();
    QThread::msleep(2);
  }
  const auto visible = restarted.filter(samples);
  assert(visible.size() == 1 && visible.first().id == a);
  assert(SDL_DetachVirtualJoystick(a));
  assert(topology.changed(source.samples()));
  assert(policy.filter(source.samples()).isEmpty());
  const auto replacement = connectPad();
  assert(replacement && replacement != b);
  assert(topology.changed(source.samples()));
  expect({replacement});
  assert(SDL_DetachVirtualJoystick(b));
  assert(topology.changed(source.samples())); // even the hidden twin
  assert(SDL_DetachVirtualJoystick(replacement));
  assert(topology.changed(source.samples()));
  assert(!topology.changed(source.samples()));
  std::puts("Verified attachment changes before filtering, stable button and ordering samples");
  std::puts("\nVerified trusted controller order, refresh, restart and hidden twin hotplug");
}
