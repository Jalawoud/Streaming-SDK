#pragma once

#include "streamsettings.h"
#include <QCoreApplication>
#include <QJsonArray>
#include <QSet>

namespace StreamingQt {

// The renderer gets display values and returns only a row and an offset.
// All authority stays with the paired viewer and the current game.
struct ViewerControl {
  enum Kind { Field, Guide, Mouse, Vrr };
  Kind kind = Field;
  QString label, owner, key;
  QStringList choices;
  int handle = 0, minimum = 0, last = 0, selected = 0;

  static QString tr(const char *text) {
    return QCoreApplication::translate("ViewerControl", text);
  }
  QString value(int index) const {
    if (index < 0 || index > last || kind == Guide) return {};
    return choices.isEmpty() ? QString::number(minimum + index) : choices.value(index);
  }
  bool allows(int index) const {
    return index >= 0 && index <= last && (kind == Guide || selected != index);
  }
  QString question(int index) const {
    if (!allows(index)) return {};
    switch (kind) {
    case Guide: return tr("Press Guide once on player one's controller in the current game?");
    case Mouse: return index ? tr("Use player one's controller as a mouse in this stream?")
                             : tr("Return player one's controller to gamepad input?");
    case Vrr: return index ? tr("Enable VRR for this game and reconnect now?")
                           : tr("Disable VRR for this game and reconnect now?");
    case Field:
      return tr("Save and apply this setting to the running plugin?\n%1\n%2  ·  %3\n%4 → %5")
          .arg(owner, key, label, value(selected), value(index));
    }
    return {};
  }
  QByteArray command(int index) const {
    if (!allows(index)) return "deny";
    switch (kind) {
    case Guide: return "guide";
    case Mouse: return index ? "mouse-on" : "mouse-off";
    case Field: return "field " + QByteArray::number(handle) + ' ' + QByteArray::number(index);
    case Vrr: break; // Handled locally by the launcher.
    }
    return "deny";
  }

  static QList<ViewerControl> read(const QJsonObject &body, const QString &vrr) {
    if (!body.value("fields").isArray() || body["fields"].toArray().size() > 16 ||
        !(body.value("mouse").isNull() || body.value("mouse").isBool())) return {};
    const QStringList toggle{tr("Off"), tr("On")};
    QList<ViewerControl> result;
    if (body["mouse"].isBool()) {
      ViewerControl guide;
      guide.kind = Guide;
      guide.label = tr("Press Guide");
      result.append(guide);
      ViewerControl mouse;
      mouse.kind = Mouse;
      mouse.label = tr("Gamepad mouse mode");
      mouse.choices = toggle;
      mouse.last = 1;
      mouse.selected = body["mouse"].toBool();
      result.append(mouse);
    }
    if (StreamSettings::validVrr(vrr)) {
      ViewerControl item;
      item.kind = Vrr;
      item.label = tr("Variable refresh rate (VRR)");
      item.choices = toggle;
      item.last = 1;
      item.selected = vrr.startsWith('1');
      result.append(item);
    }
    static const QRegularExpression ownerId(R"(\Acore\.[a-z][A-Za-z0-9_.-]{0,154}\z)");
    static const QRegularExpression name(R"(\A[A-Za-z][A-Za-z0-9_-]{0,63}\z)");
    static const QRegularExpression controls(R"([\p{Cc}\p{Cf}\p{Zl}\p{Zp}])");
    const auto plain = [](const QString &s) {
      return !s.trimmed().isEmpty() && s.size() <= 128 && !s.contains(controls);
    };
    QSet<int> used;
    for (const auto &entry : body["fields"].toArray()) {
      const auto row = entry.toObject();
      ViewerControl item;
      item.handle = row["handle"].toInt(0);
      item.owner = row["owner"].toString();
      item.key = row["key"].toString();
      item.label = row["label"].toString();
      item.selected = row["selected"].toInt(-1);
      if (item.handle < 1 || item.handle > 16 || used.contains(item.handle) ||
          !ownerId.match(item.owner).hasMatch() || !name.match(item.key).hasMatch()) continue;
      if (!plain(item.label)) item.label = item.key;
      const auto range = row["range"].toArray();
      if (row["kind"] == "boolean" && row["range"].isNull()) {
        item.choices = toggle;
      } else if (row["kind"] == "choice" && range.size() <= 256) {
        for (const auto &value : range) {
          const auto text = value.toString();
          if (!plain(text) || item.choices.contains(text)) break;
          item.choices.append(text);
        }
        if (item.choices.size() != range.size()) continue;
      } else if (row["kind"] == "integer" && range.size() == 2) {
        item.minimum = range[0].toInt();
        const int maximum = range[1].toInt();
        if (range[0] != QJsonValue(item.minimum) || range[1] != QJsonValue(maximum) ||
            maximum <= item.minimum || qint64(maximum) - item.minimum > 65535) continue;
        item.last = maximum - item.minimum;
      } else continue;
      if (!item.choices.isEmpty()) item.last = int(item.choices.size()) - 1;
      if (item.last < 1 || item.selected < 0 || item.selected > item.last) continue;
      used.insert(item.handle);
      result.append(item);
    }
    return result;
  }
};

} // namespace StreamingQt
