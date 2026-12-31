#pragma once
#include <QDebug>
#include <QDir>
#include <QJsonArray>
#include <QJsonDocument>
#include <QProcess>
#include <QRegularExpression>

namespace StreamingQt {
inline bool validLauncherUiId(const QString &id) {
  static const QRegularExpression allowed(QStringLiteral(R"(\Acore\.launcher-ui(?:\.[a-z][a-z0-9-]*)*\z)"));
  return id.size() <= 64 && allowed.match(id).hasMatch();
}

// Only the trusted, absolute companion resolves installed SDK artifacts.
// A missing pin, failed verification or invalid reply selects the bundled copy.
inline QString selectedLauncherModule(const QString &backend, const QString &id) {
  if (!QDir::isAbsolutePath(backend) || !qEnvironmentVariableIsSet("STREAMING_MODULES"))
    return {};
  QProcess verifier;
  verifier.start(backend, {"modules", "launcher-path", id});
  if (verifier.waitForFinished(5000) && verifier.exitStatus() == QProcess::NormalExit &&
      verifier.exitCode() == 0) {
    const auto reply = verifier.readAllStandardOutput().trimmed();
    if (reply.isEmpty()) return {};  // The signed store has no active selection.
    const auto files = QJsonDocument::fromJson("[" + reply + "]").array();
    if (files.size() == 1) {
      const auto file = files.first();
      if (file.isNull()) return {};
      const auto path = file.toString();
      if (!path.contains(QChar::Null) && QDir::isAbsolutePath(path)) return path;
    }
  }
  qWarning().noquote() << "[launcher] could not verify" << id << "using bundled module";
  return {};
}
} // namespace StreamingQt
