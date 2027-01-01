#pragma once

#include "streamsettings.h"
#include <QCoreApplication>
#include <QJsonArray>
#include <QSet>

namespace StreamingQt {

// The renderer gets display values and returns only a row and an offset.
// All authority stays with the paired viewer and the current game.
struct ViewerControl {
  enum Kind { Field, Guide, Mouse, Vrr, Controllers, Device, Vsync, Bitrate };
  Kind kind = Field;
  QString label, owner, key;
  QStringList choices;
  QString provider;
  bool identify = false, shared = false;
  int handle = 0, minimum = 0, last = 0, selected = 0;
  int rateStep = 0;

  static QString tr(const char *text) {
    return QCoreApplication::translate("ViewerControl", text);
  }
  QString value(int index) const {
    if (index < 0 || index > last || kind == Guide) return {};
    if (kind == Controllers) return tr("Open");
    if (kind == Bitrate) {
      if (!index) return tr("Automatic");
      const int kbps = index * rateStep;
      return tr("%1 Mbps").arg(kbps / 1000.0, 0, 'f', kbps % 1000 ? 1 : 0);
    }
    return choices.isEmpty() ? QString::number(minimum + index) : choices.value(index);
  }
  bool allows(int index) const {
    return index >= 0 && index <= last && (kind == Guide || kind == Controllers || selected != index);
  }
  QString question(int index) const {
    if (!allows(index)) return {};
    switch (kind) {
    case Controllers: return {};
    case Device:
      if (identify && index == 1) return tr("Vibrate %1 once to identify it?").arg(label);
      if (provider.isEmpty()) return {};
      return shared
          ? tr("Stop sharing %1 with %2 for this stream?").arg(label, provider)
          : tr("Share touch, motion and battery from %1 with %2 while focused?\n"
               "Access ends on unplug or when this stream closes.").arg(label, provider);
    case Guide: return tr("Press Guide once on player one's controller in the current game?");
    case Mouse: return index ? tr("Use player one's controller as a mouse in this stream?")
                             : tr("Return player one's controller to gamepad input?");
    case Vrr: return index ? tr("Enable VRR for this game and reconnect now?")
                           : tr("Disable VRR for this game and reconnect now?");
    case Vsync: return index ? tr("Enable V-Sync for this game and reconnect now?")
                             : tr("Disable V-Sync for this game and reconnect now?");
    case Bitrate:
      return tr("Change this game's bitrate from %1 to %2 and reconnect now?")
          .arg(value(selected), value(index));
    case Field:
      return tr("Save and apply this setting to the running plugin?\n%1\n%2  ·  %3\n%4 → %5")
          .arg(owner, key, label, value(selected), value(index));
    }
    return {};
  }
  QByteArray command(int index) const {
    if (!allows(index)) return "deny";
    switch (kind) {
    case Controllers: return "controllers";
    case Device:
      return "device " + QByteArray::number(handle) +
             (identify && index == 1 ? " identify" : shared ? " stop" : " share");
    case Guide: return "guide";
    case Mouse: return index ? "mouse-on" : "mouse-off";
    case Field: return "field " + QByteArray::number(handle) + ' ' + QByteArray::number(index);
    case Vrr: case Vsync: case Bitrate: break; // Handled locally by the launcher.
    }
    return "deny";
  }

  static QList<ViewerControl> read(const QJsonObject &body, const QString &vrr,
                                   const QJsonObject &video = {}, const QStringList &args = {}) {
    if (body.contains("devices")) {
      for (const auto &key : body.keys())
        if (key != "devices" && key != "ticket" && key != "source") return {};
      return readDevices(body);
    }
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
    if (body["controllers"].toBool()) {
      ViewerControl item;
      item.kind = Controllers;
      item.label = tr("Connected controllers");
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
    appendVideo(result, video, args);
    return result;
  }

private:
  // Only the trusted launcher supplies these rows. A provider's field name
  // or choice can never turn a plugin edit into a game profile change.
  static void appendVideo(QList<ViewerControl> &rows, const QJsonObject &video,
                          const QStringList &args) {
    if (!StreamSettings::validVideo(video)) return;
    QString presentation, rate, codec;
    for (const auto &arg : args) {
      auto read = [&](const QString &name, QString &value) {
        if (arg == name) return false;
        if (!arg.startsWith(name + '=')) return true;
        if (!value.isEmpty()) return false;
        value = arg.mid(name.size() + 1);
        return !value.isEmpty();
      };
      if (!read("--presentation", presentation) || !read("--bitrate", rate) ||
          !read("--profile", codec)) return;
    }
    static const QRegularExpression mode(R"(\A(?:borderless|fullscreen|windowed),([01]),[01]\z)");
    const auto active = mode.match(presentation);
    if (active.hasMatch() && video["vsync"] == (active.captured(1) == "1")) {
      ViewerControl item;
      item.kind = Vsync;
      item.label = tr("V-Sync");
      item.choices = {tr("Off"), tr("On")};
      item.last = 1;
      item.selected = video["vsync"].toBool();
      rows.append(item);
    }
    const bool pyro = codec.startsWith("pyrowave");
    if (video["codec"].toString().startsWith("pyrowave") != pyro) return;
    const int step = pyro ? 5000 : 500;
    const int limit = pyro ? 3000000 : video["unlocked"].toBool() ? 500000 : 150000;
    const int saved = video["kbps"].toInt(-1), requested = rate.toInt();
    if (saved < 0 || saved > limit || saved % step || (saved && saved != requested)) return;
    // Automatic can be resolved by the launcher before starting the viewer.
    if (!rate.isEmpty() && (requested <= 0 || requested > limit || requested % step ||
                            QString::number(requested) != rate)) return;
    ViewerControl item;
    item.kind = Bitrate;
    item.label = tr("Bitrate");
    item.rateStep = step;
    item.last = limit / step;
    item.selected = saved / step;
    rows.append(item);
  }

  static QList<ViewerControl> readDevices(const QJsonObject &body) {
    const auto list = body["devices"].toArray();
    if (list.isEmpty() || list.size() > 16) return {};
    QString source;
    if (!body["source"].isNull()) {
      static const QRegularExpression id(R"(\Acore\.controller-source(?:\.[A-Za-z0-9_-]+)*\z)");
      static const QRegularExpression hash(R"(\A[0-9a-f]{16}\z)");
      const auto binding = body["source"].toArray();
      if (binding.size() != 2 || binding[0].toString().size() > 160 ||
          !id.match(binding[0].toString()).hasMatch() || !hash.match(binding[1].toString()).hasMatch())
        return {};
      source = tr("%1 (binding %2)").arg(binding[0].toString(), binding[1].toString());
    }
    QList<ViewerControl> rows;
    QSet<int> seen;
    static const QRegularExpression labelText(R"(\A[\p{L}\p{N}\p{M} ._()+-]{0,60}\z)");
    for (const auto &entry : list) {
      const auto row = entry.toObject();
      const int slot = row["slot"].toInt();
      const auto name = row["name"].toString();
      const auto power = row["power"].toArray();
      if (slot < 1 || slot > 16 || seen.contains(slot) || !row["name"].isString() ||
          !labelText.match(name).hasMatch() || power.size() != 2 || !row["identify"].isBool() ||
          !row["saved"].isBool() || !row["shared"].isBool()) return {};
      seen.insert(slot);
      ViewerControl pad;
      pad.kind = Device;
      pad.handle = slot;
      pad.label = name.isEmpty() ? tr("Controller %1").arg(slot) : tr("P%1 · %2").arg(slot).arg(name);
      const int state = power[0].toInt(-1), percent = power[1].toInt(-1);
      if (state < 0 || state > 5 || percent < 0 || (percent > 100 && percent != 255)) return {};
      if (state == 1) pad.owner = tr("No battery");
      else if (state == 3 && percent == 255) pad.owner = tr("Wired or charging");
      else if (state == 0 || percent == 255) pad.owner = tr("Battery unknown");
      else pad.owner = tr("Battery %1%").arg(percent);
      pad.shared = row["shared"].toBool();
      const bool saved = row["saved"].toBool();
      if ((saved && !pad.shared) || (pad.shared && source.isEmpty())) return {};
      pad.owner += saved ? tr(" · Sharing from profile") : pad.shared ? tr(" · Sharing this stream")
                                                                 : tr(" · Private");
      pad.identify = row["identify"].toBool();
      pad.choices << tr("No change");
      if (pad.identify) pad.choices << tr("Identify");
      if (!saved && !source.isEmpty()) {
        pad.provider = source;
        pad.choices << (pad.shared ? tr("Stop sharing") : tr("Share this stream"));
      }
      pad.last = int(pad.choices.size()) - 1;
      rows.append(std::move(pad));
    }
    return rows;
  }
};

} // namespace StreamingQt
