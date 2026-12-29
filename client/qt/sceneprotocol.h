#pragma once
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>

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
  if (!name.match(call["operation"].toString()).hasMatch() ||
      QJsonDocument(call).toJson(QJsonDocument::Compact).size() > 2048)
    return false;
  for (auto i = call.begin(); i != call.end(); ++i) {
    if (i.key() == "operation" || (i.key() == "write" && i.value() == false)) continue;
    if ((i.key() != "path" && i.key() != "query") ||
        !names(i->toObject(), summary, i.key() + '.')) return false;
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
} // namespace StreamingQt::SceneProtocol
