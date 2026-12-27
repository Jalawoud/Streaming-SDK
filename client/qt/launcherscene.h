#pragma once
#include "launchermodule.h"
#include <QDebug>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>
#include <QResource>
#include <QUrl>

namespace StreamingQt {
// launcher-ui/1 is a trusted *application package* slot. A repository, a
// preference or a CLI URL must never be able to select executable QML.
struct LauncherUi {
  QUrl scene;
  QString id;
};

// Accept a trusted package directory and an optional companion executable.
// Without an absolute companion path only the bundled scene is eligible.
inline LauncherUi loadLauncherUi(const QDir &directory, const QString &backend = {}) {
  if (!directory.isAbsolute()) return {};
  QFile binding(directory.filePath("launcher-ui.json"));
  if (!binding.open(QIODevice::ReadOnly)) return {};
  const auto bytes = binding.read(4097);
  if (bytes.size() > 4096) return {};
  const auto descriptor = QJsonDocument::fromJson(bytes).object();
  const auto id = descriptor.value("id").toString();
  const auto name = descriptor.value("name").toString();
  static const QRegularExpression allowed(QStringLiteral(R"(\Acore\.launcher-ui(?:\.[a-z][a-z0-9-]*)*\z)"));
  if (descriptor.value("contract").toString() != "launcher-ui/1" ||
      id.size() > 64 || !allowed.match(id).hasMatch() ||
      name.trimmed().isEmpty() || name.toUtf8().size() > 128) return {};
  for (auto ch : name) if (ch.category() == QChar::Other_Control) return {};
  const auto bundled = directory.filePath(id + ".rcc");
  auto load = [](const QString &path) {
    if (!QResource::registerResource(path)) return false;
    if (QFile::exists(":/Main.qml")) return true;
    QResource::unregisterResource(path);
    return false;
  };
  if (!QFileInfo(bundled).isFile()) return {};
  const auto selected = selectedLauncherModule(backend, id);
  if ((selected.isEmpty() || !load(selected)) && !load(bundled)) return {};
  qInfo().noquote() << "[launcher] loaded" << id << "(launcher-ui/1)";
  return {QUrl(QStringLiteral("qrc:/Main.qml")), id};
}
} // namespace StreamingQt
