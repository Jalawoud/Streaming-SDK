#pragma once
#include <QJsonDocument>
#include <QJsonArray>
#include <QJsonObject>
#include <QRegularExpression>
#include <QSet>
#include <algorithm>

// The launcher may select declared public fields. Ordinary request bodies,
// callbacks and lifecycle operations require a separate application policy.
// Protocol validation still runs in the companion against its own package.
namespace StreamingQt::SceneProtocol {

inline bool names(const QJsonObject &values, QStringList &summary, const QString &prefix,
                  bool integers = false) {
  static const QRegularExpression field(R"(\A[a-zA-Z][a-zA-Z0-9_.-]{0,63}\z)");
  static const QRegularExpression token(R"(\A[a-zA-Z0-9_~-][a-zA-Z0-9_.~-]{0,63}\z)");
  if (values.isEmpty() || values.size() > (integers ? 4 : 8)) return false;
  for (auto i = values.begin(); i != values.end(); ++i) {
    if (!field.match(i.key()).hasMatch()) return false;
    if (integers ? i->toInt(-1) < 0 : !token.match(i->toString()).hasMatch()) return false;
    summary << prefix + i.key() + " = " + i->toVariant().toString();
  }
  return true;
}

inline bool invocation(const QJsonObject &request, QStringList &summary) {
  if (request.isEmpty() || QJsonDocument(request).toJson(QJsonDocument::Compact).size() > 2048)
    return false;
  for (auto i = request.begin(); i != request.end(); ++i) {
    if (i.key() == "values") {
      if (!names(i->toObject(), summary, "launch.")) return false;
    } else if (i.key() == "refresh_millihz") {
      const int rate = i->toInt();
      if (rate < 10000 || rate > 9999000) return false;
      summary << "refresh_millihz = " + QString::number(rate);
    } else if (i.key() == "announce") {
      if (!names(i->toObject(), summary, "announce.", true)) return false;
    } else return false;
  }
  return true;
}

inline bool pairedRead(const QJsonObject &call, QStringList &summary) {
  static const QRegularExpression name(R"(\A[a-zA-Z][a-zA-Z0-9_.-]{0,63}\z)");
  if (!call["operation"].isString() || !name.match(call["operation"].toString()).hasMatch() ||
      QJsonDocument(call).toJson(QJsonDocument::Compact).size() > 2048)
    return false;
  for (auto i = call.begin(); i != call.end(); ++i) {
    if (i.key() == "operation" || (i.key() == "write" && i.value() == false)) continue;
    if (i.key() == "path" || i.key() == "query") {
      if (!names(i->toObject(), summary, i.key() + '.')) return false;
    } else if (i.key() == "if_none_match") {
      const auto etag = i->toString();
      if (!i->isString() || etag.isEmpty() || etag.size() > 256 ||
          !std::all_of(etag.cbegin(), etag.cend(), [](QChar c) {
            return c.unicode() >= 0x21 && c.unicode() <= 0x7e;
          })) return false;
      summary << "conditional read";
    } else if (i.key() == "range") {
      if (!i->isArray()) return false;
      const auto range = i->toArray();
      if (range.size() != 2 || !range[0].isDouble() || !range[1].isDouble()) return false;
      const auto first = range[0].toInteger(-1), last = range[1].toInteger(-1);
      constexpr qint64 maxRangeBytes = 1024 * 1024;
      if (first < 0 || last < first || range[0].toDouble() != first || range[1].toDouble() != last ||
          last >= maxRangeBytes || last - first >= maxRangeBytes) return false;
      summary << QStringLiteral("range %1-%2").arg(first).arg(last);
    } else return false;
  }
  return true;
}

inline QJsonObject publicReply(const QVariantMap &source) {
  const auto reply = QJsonObject::fromVariantMap(source);
  const auto status = reply["status"].toInt();
  if (status < 100 || status > 599) return {};
  QJsonObject out{{"status", status}};
  for (const auto *name : {"etag", "content_type"}) {
    if (!reply.contains(name)) continue;
    if (reply[name].isNull() || reply[name].isUndefined()) continue;
    const auto text = reply[name].toString();
    if (!reply[name].isString() || text.size() > 512) return {};
    out[name] = text;
  }
  if (reply.contains("body")) {
    const auto hex = reply["body"].toString();
    if (!reply["body"].isString() || hex.size() > 131072 ||
        QByteArray::fromHex(hex.toLatin1()).toHex() != hex.toLatin1()) return {};
    out["body"] = hex;
  }
  return out;
}

// The broker derives wake availability from its saved endpoint and policy.
// Never serialize the address, pairing identity or a caller's wake hint.
inline QJsonObject publicPcInfo(const QVariantMap &saved, bool canWake) {
  QJsonObject result{{"canWake", canWake}};
  const auto game = saved.value("game");
  if (game.metaType().id() == QMetaType::QString) result["game"] = game.toString();
  const auto sleep = saved.value("sleep");
  if (sleep.metaType().id() == QMetaType::Bool) result["sleep"] = sleep.toBool();
  return result;
}

// Earlier launcher-ui/1 scenes test the presence of lastInfo(ep).mac before
// offering wakePc(ep). Expose the same single bit only in the local QML view.
// A positive hint is never authority to send a packet.
inline QVariantMap scenePcInfo(const QJsonObject &info) {
  QVariantMap result;
  if (info["game"].isString()) result.insert("game", info["game"].toString());
  if (info["sleep"].isBool()) result.insert("sleep", info["sleep"].toBool());
  if (info["canWake"].isBool()) {
    const bool available = info["canWake"].toBool();
    result.insert("canWake", available);
    if (available) result.insert("mac", true);
  }
  return result;
}

// Translate the companion's fixed connectivity summary into a small public
// result. Raw diagnostics, addresses, and unknown port labels never cross the
// isolated-scene boundary.
inline const QStringList &standardConnectivityPorts() {
  static const QStringList ports{"TCP 47984", "TCP 47989", "TCP 48010", "UDP 47998",
                                 "UDP 47999", "UDP 48000", "UDP 48010"};
  return ports;
}

inline QJsonObject publicConnectivity(const QString &text) {
  if (text == "Test infrastructure unreachable; the result is inconclusive.")
    return {{"status", "inconclusive"}, {"blocked", QJsonArray{}}};
  if (text == "Streaming ports do not appear blocked. This test does not verify the host firewall.")
    return {{"status", "clear"}, {"blocked", QJsonArray{}}};
  static const QRegularExpression format(
      R"(\AApparently blocked: ([A-Z0-9, /-]{1,256})\. Check your network policy and try another network\.\z)");
  const auto match = format.match(text);
  if (!match.hasMatch()) return {};
  const auto &allowed = standardConnectivityPorts();
  QJsonArray blocked;
  const auto labels = match.captured(1).split(", ", Qt::KeepEmptyParts);
  if (labels.isEmpty() || labels.size() > allowed.size()) return {};
  QSet<QString> seen;
  for (const auto &label : labels) {
    if (label.isEmpty() || !allowed.contains(label) || seen.contains(label)) return {};
    seen.insert(label);
    blocked.append(label);
  }
  return {{"status", "blocked"}, {"blocked", blocked}};
}

inline bool validConnectivity(const QJsonObject &result) {
  if (result.size() != 2 || !result["status"].isString() || !result["blocked"].isArray()) return false;
  const auto status = result["status"].toString();
  const auto blocked = result["blocked"].toArray();
  if (status != "blocked") return (status == "clear" || status == "inconclusive") && blocked.isEmpty();
  const auto &allowed = standardConnectivityPorts();
  if (blocked.isEmpty() || blocked.size() > allowed.size()) return false;
  QSet<QString> seen;
  for (const auto &entry : blocked) {
    if (!entry.isString() || !allowed.contains(entry.toString()) || seen.contains(entry.toString())) return false;
    seen.insert(entry.toString());
  }
  return true;
}

inline QString connectivitySummary(const QJsonObject &result) {
  if (!validConnectivity(result)) return {};
  const auto status = result["status"].toString();
  if (status == "inconclusive") return QStringLiteral("Test infrastructure unreachable; the result is inconclusive.");
  if (status == "clear") return QStringLiteral("Streaming ports do not appear blocked. This test does not verify the host firewall.");
  QStringList labels;
  for (const auto &entry : result["blocked"].toArray()) labels.append(entry.toString());
  return QStringLiteral("Apparently blocked: %1. Check your network policy and try another network.").arg(labels.join(", "));
}
} // namespace StreamingQt::SceneProtocol
