#pragma once

#include <QCryptographicHash>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>
#include <QUrl>

// Only a trusted settings window can construct a file selection. The viewer
// independently verifies every digest on the snapshots it will actually use.
namespace StreamingQt::DrawResources {
inline constexpr auto key = "launcher/v1/drawResources";

inline bool assigned(const QString &id, const QString &draw) {
  static const QRegularExpression valid(
      QStringLiteral(R"(\Acore\.video-draw(?:\.[a-z][a-z0-9-]*)+\z)"));
  if (id.size() > 64 || !valid.match(id).hasMatch()) return false;
  for (const auto &entry : draw.split(','))
    if (entry.startsWith(id + "=") && entry.size() > id.size() + 1) return true;
  return false;
}

inline QString owner(const QString &selection) {
  if (selection.size() > 12288) return {};
  return QJsonDocument::fromJson(selection.toUtf8()).object().value("binding").toString();
}

inline QJsonObject file(const QUrl &url, const QByteArray &magic, qint64 limit) {
  if (!url.isLocalFile() || !url.authority().isEmpty() || url.hasFragment() || url.hasQuery()) return {};
  const auto path = QDir::fromNativeSeparators(url.toLocalFile());
  if (!QDir::isAbsolutePath(path) || path.startsWith("//") || path.contains(QChar::Null)
      || path.toUtf8().size() > 4096 || path != QDir::cleanPath(path)) return {};
#ifdef Q_OS_WIN
  if (path.mid(1, 2) != ":/" || path.indexOf(':', 2) != -1) return {};
#endif
  const QFileInfo info(path);
  if (!info.isFile() || info.isSymLink() || info.isJunction()) return {};
  QFile source(path);
  if (!source.open(QIODevice::ReadOnly)) return {};
  const qint64 size = source.size();
  if (size < 64 || size > limit || source.peek(magic.size()) != magic) return {};
  QCryptographicHash hash(QCryptographicHash::Sha256);
  for (qint64 read = 0; read < size;) {
    const auto bytes = source.read(qMin<qint64>(65536, size - read));
    if (bytes.isEmpty()) return {};
    hash.addData(bytes);
    read += bytes.size();
  }
  if (!source.atEnd() || source.error() != QFile::NoError) return {};
  return {{"path", path}, {"digest", QString::fromLatin1(hash.result().toHex())}};
}

inline QString select(const QString &program, const QString &id, const QString &draw,
                      const QUrl &resource, const QUrl &translator = {}) {
#if defined(Q_OS_LINUX) || defined(Q_OS_WIN)
  if (!assigned(id, draw) || !QDir::isAbsolutePath(program)) return {};
  const auto stem = QDir::cleanPath(QFileInfo(program).absolutePath()) + "/core-plugins/" + id;
#ifdef Q_OS_WIN
  const auto image = file(QUrl::fromLocalFile(stem + ".dll"), "MZ", 64 << 20);
  if (!translator.isEmpty()) return {};
#else
  const auto image = file(QUrl::fromLocalFile(stem + ".so"), "\177ELF", 64 << 20);
#endif
  if (image.isEmpty() || !resource.toLocalFile().endsWith(".dll", Qt::CaseInsensitive)) return {};
  const auto data = file(resource, "MZ", 64 << 20);
  if (data.isEmpty()) return {};
  QJsonObject receipt{{"binding", id}, {"image", image.value("digest")}, {"data", data}};
#ifdef Q_OS_LINUX
  if (!translator.isEmpty()) {
    const auto helper = file(translator, "\177ELF", 32 << 20);
    if (helper.isEmpty()) return {};
    receipt.insert("translator", helper);
  }
#endif
  const auto bytes = QJsonDocument(receipt).toJson(QJsonDocument::Compact);
  if (bytes.size() <= 12288) return QString::fromUtf8(bytes);
#else
  Q_UNUSED(program)
  Q_UNUSED(id)
  Q_UNUSED(draw)
  Q_UNUSED(resource)
  Q_UNUSED(translator)
#endif
  return {};
}
} // namespace StreamingQt::DrawResources
