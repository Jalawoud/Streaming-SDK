#pragma once

#include "streamsettings.h"
#include <QJsonArray>
#include <QObject>
#include <QTimer>
#include <QVariantList>
#include <functional>
#include <utility>

namespace StreamingQt {
// Optional addition to launcher-ui/1. One request at a time, with no shared
// state or caller identifiers on the wire. Applications bind this object to
// one live scene. Returning true means queued, not granted or completed.
class LauncherActions final : public QObject {
  Q_OBJECT
  Q_PROPERTY(bool busy READ busy NOTIFY busyChanged)
  Q_PROPERTY(int version READ version CONSTANT)

public:
  using Send = std::function<void(const QJsonObject &)>;
  explicit LauncherActions(Send transport = {}) : send(std::move(transport)) {
    deadline.setSingleShot(true);
    connect(&deadline, &QTimer::timeout, this, [this] { complete(false, {}); });
  }
  int version() const { return 1; }
  bool busy() const { return !pending.isEmpty(); }
  void setTransport(Send transport) { send = std::move(transport); }

  Q_INVOKABLE bool wakePc(const QString &endpoint) {
    return submit("wake", {{"ep", endpoint}});
  }
  Q_INVOKABLE bool renamePc(const QString &endpoint, const QString &label) {
    return submit("renamePc", {{"ep", endpoint}, {"label", label}});
  }
  Q_INVOKABLE bool forgetPc(const QString &endpoint) {
    return submit("forgetPc", {{"ep", endpoint}});
  }
  Q_INVOKABLE bool setAutoDiscovery(bool enabled) {
    return submit("setAutoDiscovery", {{"enabled", enabled}});
  }
  Q_INVOKABLE bool setDirect(const QString &endpoint, const QString &appId) {
    return submit("setDirect", {{"ep", endpoint}, {"app", appId}});
  }
  Q_INVOKABLE bool setHidden(const QString &endpoint, const QString &appId, bool hidden) {
    return submit("setHidden", {{"ep", endpoint}, {"app", appId}, {"hidden", hidden}});
  }
  Q_INVOKABLE bool setLaunchPreference(const QString &endpoint, bool enabled) {
    return submit("setLaunchPreference", {{"ep", endpoint}, {"enabled", enabled}});
  }
  Q_INVOKABLE bool requestControllers() { return submit("controllers", {}); }
  Q_INVOKABLE bool saveControllers(const QVariantList &rows) {
    if (rows.isEmpty() || rows.size() > 16) return false;
    return submit("saveControllers", {{"controllers", QJsonArray::fromVariantList(rows)}});
  }
  Q_INVOKABLE bool loadStream(const QString &endpoint, const QString &appId) {
    return submit("loadStream", {{"ep", endpoint}, {"app", appId}});
  }
  Q_INVOKABLE bool saveStream(const QString &endpoint, const QString &appId, const QVariantMap &changes) {
    const auto patch = QJsonObject::fromVariantMap(changes);
    return StreamSettings::validPatch(patch) &&
           submit("saveStream", {{"ep", endpoint}, {"app", appId}, {"patch", patch}});
  }
  Q_INVOKABLE bool clearGame(const QString &endpoint, const QString &appId) {
    return !appId.isEmpty() && submit("clearGame", {{"ep", endpoint}, {"app", appId}});
  }

  void receive(const QJsonObject &reply) {
    if (reply["op"] == "launcher.controllersChanged/1" && reply.size() == 1) {
      emit controllersChanged();
      return;
    }
    if (reply["op"] != "launcher.reply/1" || !busy() || reply["seq"].toInt() != serial ||
        reply["action"] != pending) return;
    complete(reply["ok"].toBool(), reply["value"].toObject().toVariantMap());
  }

signals:
  void busyChanged();
  // The last approved aliases have expired. This carries no device data.
  void controllersChanged();
  void finished(QString action, bool ok, QVariantMap value);

private:
  bool submit(QString action, const QJsonObject &body) {
    if (!send || busy() || QJsonDocument(body).toJson(QJsonDocument::Compact).size() > 8192) return false;
    serial = (serial % 0x3fffffff) + 1;
    pending = std::move(action);
    deadline.start(65000);
    emit busyChanged();
    // Even a linked adapter delivers completion asynchronously.
    const QJsonObject request{{"op", "launcher.action/1"}, {"seq", serial},
                              {"action", pending}, {"body", body}};
    QTimer::singleShot(0, this, [this, request] {
      if (send && busy() && serial == request["seq"].toInt()) send(request);
    });
    return true;
  }
  void complete(bool ok, QVariantMap value) {
    deadline.stop();
    const auto action = std::exchange(pending, {});
    emit busyChanged();
    emit finished(action, ok, std::move(value));
  }
  Send send;
  QTimer deadline;
  int serial = 0;
  QString pending;
};
} // namespace StreamingQt
