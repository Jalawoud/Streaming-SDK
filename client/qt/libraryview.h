#pragma once

#include <QDir>
#include <QHash>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>
#include <QVariant>
#include <utility>

namespace StreamingQt {
// Trusted, per-launch selection. No scene method can install a contributor,
// choose a different library, widen its selection or submit worker payloads.
class LibraryView {
  QStringList scope;
  QList<qsizetype> positions;
  static bool label(const QString &value) {
    static const QRegularExpression controls(
        R"([\p{Cc}\x{061c}\x{200b}-\x{200f}\x{2028}-\x{202e}\x{2060}-\x{206f}\x{feff}])");
    return value.isValidUtf16() && !value.trimmed().isEmpty() &&
           value.toUtf8().size() <= 512 && !controls.match(value).hasMatch();
  }

public:
  static constexpr qsizetype limit = 64 * 1024;
  bool enabled() const { return !scope.isEmpty(); }
  bool pending() const { return !positions.isEmpty(); }

  // REVIEW RECEIPT ENDPOINT HOST_ID_HEX APP_ID [APP_ID ...]
  bool configure(const QStringList &args) {
    static const QRegularExpression receipt(R"(\A[0-9a-f]{64}\z)");
    static const QRegularExpression host(R"(\A(?:[0-9a-f]{2}){1,512}\z)");
    if (enabled() || args.size() < 5 || args.size() > 68 ||
        !QDir::isAbsolutePath(args[0]) || !receipt.match(args[1]).hasMatch() ||
        !label(args[2]) || !host.match(args[3]).hasMatch())
      return false;
    for (qsizetype i = 4; i < args.size(); ++i)
      if (!label(args[i]) || args[i] == "0" || args.indexOf(args[i], 4) != i)
        return false;
    scope = args;
    return true;
  }
  QStringList command() const {
    return {"plugins", "peers-v1", "library", scope.at(0), scope.at(1)};
  }
  QByteArray prepare(const QString &endpoint, const QString &identity, const QVariantList &games) {
    if (!enabled() || pending() || endpoint != scope[2] || identity != scope[3]) return {};
    QHash<QString, qsizetype> byId;
    for (qsizetype i = 0; i < games.size(); ++i) {
      const auto id = games.at(i).toMap().value("appid").toString();
      if (byId.contains(id)) return {};
      byId.insert(id, i);
    }
    QList<qsizetype> indices;
    QJsonArray rows;
    for (qsizetype i = 4; i < scope.size(); ++i) {
      const auto index = byId.value(scope[i], -1);
      if (index < 0) return {};
      const auto game = games.at(index).toMap();
      const auto title = game.value("name").toString();
      if (!label(title)) return {};
      // The companion keeps running state local and assigns per-call slots.
      rows.append(QJsonObject{{"title", title}, {"running", game.value("running").toBool()}});
      indices.append(index);
    }
    const auto bytes = QJsonDocument(rows).toJson(QJsonDocument::Compact);
    if (bytes.size() > limit) return {};
    positions = std::move(indices);
    return bytes;
  }

  // Always keep the immutable source snapshot. Any error discards the whole
  // contribution, including previously received edits.
  QVariantList finish(const QVariantList &games, const QByteArray &bytes) {
    const auto indices = std::exchange(positions, {});
    if (indices.isEmpty() || bytes.isEmpty() || bytes.size() > limit) return games;
    const auto edits = QJsonDocument::fromJson(bytes).array();
    if (edits.size() != indices.size()) return games;
    auto result = games;
    for (qsizetype i = 0; i < indices.size(); ++i) {
      const auto index = indices[i];
      auto row = games.value(index).toMap();
      const auto edit = edits.at(i).toObject();
      const auto order = edit.value("order").toInt(32768);
      if (row.value("appid").toString() != scope[i + 4] ||
          edit.size() != 3 || order < -32768 || order > 32767 ||
          !edit.value("visible").isBool() ||
          (!edit.value("alias").isNull() && !label(edit.value("alias").toString())))
        return games;
      auto view = edit.toVariantMap();
      if (row.value("running").toBool()) view["visible"] = true;
      row.insert("libraryView", view);
      result[index] = row;
    }
    return result;
  }
};
} // namespace StreamingQt
