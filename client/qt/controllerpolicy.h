#pragma once

#include "closingprocesses.h"
#include "padbackend.h"
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QMessageAuthenticationCode>
#include <QProcess>
#include <QSet>
#include <QTimer>
#include <QtEndian>
#include <algorithm>

namespace StreamingQt::LauncherInput {
// Observe the launcher's existing, unfiltered navigation samples. A change
// in button state, enumeration order or visibility is not an attachment.
// Never feed a fabricated empty sample while input is suspended.
class ControllerTopology {
  QVector<unsigned> previous;
  bool known = false;
public:
  bool changed(const QVector<Sample> &samples) {
    if (known && previous.size() == samples.size() &&
        std::equal(previous.cbegin(), previous.cend(), samples.cbegin(),
                   [](unsigned id, const Sample &s) { return id == s.id; }))
      return false;
    // PadDevices already rejects duplicate IDs and limits batches to 64.
    const bool different = known && (previous.size() != samples.size() ||
        std::any_of(samples.cbegin(), samples.cend(),
                    [this](const auto &s) { return !previous.contains(s.id); }));
    previous.clear();
    for (const auto &sample : samples) previous.append(sample.id);
    known = true;
    return different;
  }
};

// Application-side only. The launcher scene gets normal navigation events,
// never paths, serial numbers, profile keys or a raw input API.
class ControllerPolicy : public QObject {
  QProcess *const process = new QProcess(this);
  QTimer deadline;
  bool ready = true, again = false;
  QString backend;
  QByteArray salt;
  struct Route { int rank; bool visible; };
  QHash<QByteArray, Route> routes;
  QVector<unsigned> devices;
  QVector<int> indices;
  struct Attachment { QByteArray key; quint32 ordinal; };
  QHash<unsigned, Attachment> live;

  static bool validHex(const QByteArray &value, int bytes) {
    return value.size() == bytes * 2 && QByteArray::fromHex(value).toHex() == value;
  }

  bool decode(QByteArray data) {
    salt.clear();
    routes.clear();
    devices.clear();
    indices.clear();
    if (data.trimmed() == "null") return true;
    if (data.size() > 65536) return false;
    const auto obj = QJsonDocument::fromJson(data).object();
    const auto key = obj["salt"].toString().toLatin1();
    const auto list = obj["controllers"].toArray();
    if (!validHex(key, 32) || !obj["controllers"].isArray() || list.size() > 128) return false;
    salt = QByteArray::fromHex(key);
    for (const auto &entry : list) {
      const auto route = entry.toObject();
      const auto id = route["id"].toString().toLatin1();
      if (!validHex(id, 16) || routes.contains(id) || !route["visible"].isBool()) return false;
      routes.insert(id, Route{int(routes.size()), route["visible"].toBool()});
    }
    return true;
  }

  void rebuild(const QVector<Sample> &samples) {
    indices.clear();
    devices.clear();
    QSet<unsigned> attached;
    for (const auto &sample : samples) attached.insert(sample.id);
    for (auto it = live.begin(); it != live.end();) {
      if (attached.contains(it.key())) ++it;
      else it = live.erase(it);
    }
    QVector<int> ranks;
    for (const auto &sample : samples) {
      devices.append(sample.id);
      ranks.append(128 + int(devices.size()));
#ifdef LAUNCHER_SDL_GAMEPAD
      auto *pad = SDL_GetGamepadFromID(sample.id);
      if (!pad) continue; // Never match an XInput alias to an SDL device.
      // Keep this encoding in sync with runtime/src/input/profile.rs.
      QByteArray data("Streaming/controller/v1:");
      auto number = [&](auto n) {
        const auto little = qToLittleEndian(n);
        data.append(reinterpret_cast<const char *>(&little), sizeof(little));
      };
      number(quint16(SDL_GetGamepadVendor(pad)));
      number(quint16(SDL_GetGamepadProduct(pad)));
      const auto *serial = SDL_GetGamepadSerial(pad);
      if (serial && *serial) {
        data.append('s');
        data.append(serial);
      } else {
        data.append('p');
        if (const auto *path = SDL_GetGamepadPath(pad)) data.append(path);
      }
      // Keep the discriminator of each remaining attachment across unplug,
      // so a hidden anonymous twin cannot inherit its sibling's visibility.
      auto active = live.constFind(sample.id);
      if (active == live.cend() || active->key != data) {
        quint32 ordinal = 0;
        while (std::any_of(live.cbegin(), live.cend(), [&](const Attachment &a) {
          return a.key == data && a.ordinal == ordinal;
        })) ++ordinal;
        live.insert(sample.id, {data, ordinal});
      }
      data.append(char(0));
      number(live.value(sample.id).ordinal);
      const auto id = QMessageAuthenticationCode::hash(data, salt, QCryptographicHash::Sha256).left(16).toHex();
      auto route = routes.constFind(id);
      if (route != routes.cend()) {
        if (!route->visible) continue;
        ranks.last() = route->rank;
      }
      indices.append(int(devices.size()) - 1);
#endif
    }
    std::sort(indices.begin(), indices.end(), [&](int a, int b) { return ranks[a] < ranks[b]; });
  }

public:
  explicit ControllerPolicy(QString path) : backend(std::move(path)) {
    deadline.setSingleShot(true);
    connect(&deadline, &QTimer::timeout, process, &QProcess::kill);
    connect(process, &QProcess::finished, this, [this](int code, QProcess::ExitStatus status) {
      deadline.stop();
      if (std::exchange(again, false)) {
        refresh();
        return;
      }
      ready = code == 0 && status == QProcess::NormalExit && decode(process->readAllStandardOutput());
      if (!ready) qWarning("Controller layout unavailable, navigation paused");
    });
    connect(process, &QProcess::errorOccurred, this, [this](QProcess::ProcessError error) {
      if (error == QProcess::FailedToStart) {
        deadline.stop();
        ready = false;
        qWarning("Controller layout backend unavailable");
      }
    });
    refresh();
  }
  ~ControllerPolicy() override {
    deadline.stop();
    detail::ClosingProcesses closing;
    closing.stop(process);
  }
  void refresh() {
    if (backend.isEmpty()) return;
    ready = false;
    if (process->state() != QProcess::NotRunning) {
      again = true;
      return;
    }
    process->start(backend, {"ui-controller-policy-v1"}, QIODevice::ReadOnly);
    deadline.start(5000);
  }
  QVector<Sample> filter(const QVector<Sample> &samples) {
    if (!ready) return {};
    if (routes.isEmpty()) return samples;
    if (devices.size() != samples.size() ||
        !std::equal(devices.cbegin(), devices.cend(), samples.cbegin(),
                    [](unsigned id, const Sample &s) { return id == s.id; }))
      rebuild(samples);
    QVector<Sample> ordered;
    for (const auto index : std::as_const(indices)) ordered.append(samples.at(index));
    return ordered;
  }
};
} // namespace StreamingQt::LauncherInput
