#pragma once
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>
#include <QStringList>

// Portable launch preferences. This vocabulary deliberately cannot select
// packages, credentials, capture devices, paths, host addresses or a session.
namespace StreamingQt::StreamSettings {

inline bool validVrr(const QString &text) {
  // Match the live runtime's VrrSettings::parse ranges. Profiles retain all
  // six values even when disabled so re-enabling restores the same settings.
  static const QRegularExpression form(
      R"(\A[01],([0-9]{1,4})(ms)?,([0-9]{4}),([0-9]{2,3}),([0-9]{3,4}),[01]\z)");
  const auto match = form.match(text);
  if (!match.hasMatch()) return false;
  const int buffer = match.captured(1).toInt(), target = match.captured(3).toInt();
  const int window = match.captured(4).toInt(), tolerance = match.captured(5).toInt();
#ifdef Q_OS_LINUX
  constexpr int legacyMax = 6000;
#else
  constexpr int legacyMax = 4000;
#endif
  return (match.captured(2).isEmpty() ? buffer >= 250 && buffer <= legacyMax
                                       : buffer >= 1 && buffer <= 50) &&
         target >= 9000 && target <= 9999 && window >= 10 && window <= 300 &&
         tolerance >= 250 && tolerance <= 2000 && tolerance % 250 == 0;
}

inline bool validInput(const QJsonObject &input) {
  if (input.isEmpty()) return false;
  static const QStringList switches{"absolute", "trackpad", "swapMouse", "reverse",
                                    "swapPad", "forcePad", "background", "padMouse"};
  for (auto i = input.begin(); i != input.end(); ++i) {
    if (i.key() == "grab") {
      const int grab = i->toInt(-1);
      if (grab < 0 || grab > 2) return false;
    } else if (!switches.contains(i.key()) || !i->isBool()) return false;
  }
  return true;
}

inline bool validVideo(const QJsonObject &video) {
  if (video.isEmpty() || video.contains("width") != video.contains("height")) return false;
  static const QStringList switches{"unlocked", "hdr", "vsync", "pacing", "ultraLowLatency", "stats",
                                    "muteHost", "muteInactive", "optimize"};
  static const QRegularExpression codec(R"(\A(?:(?:h264|(?:hevc|av1|pyrowave)(?:10)?)(?:-444)?)?\z)");
  for (auto i = video.begin(); i != video.end(); ++i) {
    const auto key = i.key();
    const int n = i->toInt(-1);
    if (switches.contains(key)) {
      if (!i->isBool()) return false;
    } else if (key == "width" || key == "height") {
      if (n < 256 || n > 8192) return false;
    } else if (key == "fps") {
      if (n < 10 || n > 9999) return false;
    } else if (key == "fpsPreset") {
      if (!QStringList{"maximum", "custom", "fixed"}.contains(i->toString())) return false;
    } else if (key == "codec") {
      if (!i->isString() || !codec.match(i->toString()).hasMatch()) return false;
    } else if (key == "decoder") {
      if (!QStringList{"auto", "hardware", "software"}.contains(i->toString())) return false;
    } else if (key == "display") {
      if (!QStringList{"fullscreen", "windowed", "borderless"}.contains(i->toString())) return false;
    } else if (key == "channels") {
      if (n != 2 && n != 6 && n != 8) return false;
    } else if (key == "kbps") {
      if (n < 0 || n > 3000000 || n % 500) return false;
    } else if (key == "pace") {
      if (n < 0 || n > 9999) return false;
    } else if (key != "input" || !validInput(i->toObject())) return false;
  }
  if (video["width"].toInt() * video["height"].toInt() > 3840 * 2160) return false;
  if (video.contains("codec")) {
    const bool pyro = video["codec"].toString().startsWith("pyrowave");
    const int rate = video["kbps"].toInt();
    if (pyro ? rate % 5000 != 0 : rate > 500000) return false;
  }
  return true;
}

inline bool validPatch(const QJsonObject &patch) {
  if (patch.isEmpty() || patch.size() > 4 ||
      QJsonDocument(patch).toJson(QJsonDocument::Compact).size() > 4096) return false;
  for (auto i = patch.begin(); i != patch.end(); ++i) {
    if (i.key() == "video") {
      if (!validVideo(i->toObject())) return false;
    } else if (i.key() == "vrr") {
      if (!validVrr(i->toString())) return false;
    } else if ((i.key() != "grayscale" && i.key() != "overlay") || !i->isBool()) return false;
  }
  return true;
}

// Merge only the fields the user approved. This preserves app-only data
// (for example a trace setting) without copying it to a worker.
inline QJsonObject merged(QJsonObject profile, const QJsonObject &patch) {
  for (auto i = patch.begin(); i != patch.end(); ++i) {
    if (i->isObject() && (i.key() == "video" || i.key() == "input"))
      profile[i.key()] = merged(profile[i.key()].toObject(), i->toObject());
    else
      profile[i.key()] = i.value();
  }
  return profile;
}

// Translate checked preferences onto an existing host-constructed launch.
// No caller may use this helper to import arbitrary options. The runtime
// remains the final authority for provider and hardware compatibility.
inline bool applyArgs(QStringList &args, const QJsonObject &patch) {
  if (!validPatch(patch)) return false;
  auto next = args;
  auto option = [&](const QString &name, const QString &fallback = {}) {
    for (const auto &arg : std::as_const(next))
      if (arg.startsWith(name + '=')) return arg.mid(name.size() + 1);
    return fallback;
  };
  auto replace = [&](const QString &name, const QString &value = {}) {
    next.removeIf([&](const QString &arg) { return arg == name || arg.startsWith(name + '='); });
    if (!value.isEmpty()) next.append(name + '=' + value);
  };
  auto toggle = [&](const QString &name, bool enabled) {
    next.removeAll(name);
    if (enabled) next.append(name);
  };
  const auto video = patch["video"].toObject();
  if (video.contains("width") || video.contains("fps")) {
    const auto mode = option("--mode", "1280x720x60").split('x');
    if (mode.size() != 3) return false;
    const int w = video["width"].toInt(mode[0].toInt()), h = video["height"].toInt(mode[1].toInt());
    const int fps = video["fps"].toInt(mode[2].toInt());
    if (!validVideo({{"width", w}, {"height", h}, {"fps", fps}})) return false;
    replace("--mode", QStringLiteral("%1x%2x%3").arg(w).arg(h).arg(fps));
  }
  if (video.contains("codec") || video.contains("hdr")) {
    const auto was = option("--profile");
    auto name = video["codec"].toString(was.section("-hdr", 0, 0));
    const bool hdr = video["hdr"].toBool(was.endsWith("-hdr"));
    if (hdr && !name.isEmpty() && !name.startsWith("h264")) {
      if (!name.contains("10")) name.insert(name.section('-', 0, 0).size(), "10");
      name.append("-hdr");
    }
    replace("--profile", name);
  }
  if (video.contains("kbps")) {
    const int rate = video["kbps"].toInt();
    const bool pyro = option("--profile").startsWith("pyrowave");
    if (pyro ? rate % 5000 != 0 : rate > 500000) return false;
    replace("--bitrate", rate ? QString::number(rate) : QString{});
  }
  if (video.contains("pace") || video.contains("codec")) {
    const int pace = video["pace"].toInt(option("--packet-pace").toInt());
    replace("--packet-pace", option("--profile").startsWith("pyrowave") && pace
                                 ? QString::number(pace) : QString{});
  }
  if (video.contains("channels")) replace("--channels", QString::number(video["channels"].toInt()));
  if (video.contains("decoder")) replace("--decoder", video["decoder"].toString());
  if (patch.contains("vrr")) {
    const auto vrr = patch["vrr"].toString();
    replace("--vrr", vrr.startsWith('1') ? vrr : "0");
    if (!option("--repair-tolerance-us").isEmpty())
      replace("--repair-tolerance-us", vrr.startsWith('1') ? vrr.section(',', 4, 4) : "500");
  }
  if (video.contains("display") || video.contains("vsync") || video.contains("pacing") ||
      video.contains("ultraLowLatency") || patch.contains("vrr")) {
    const auto old = option("--presentation", "fullscreen,1,0").split(',');
    if (old.size() != 3) return false;
    const bool vsync = video["vsync"].toBool(old[1] == "1");
    const bool vrr = option("--vrr").startsWith('1');
    const bool latency = vsync && video["ultraLowLatency"].toBool(next.contains("--ultra-low-latency"));
    const bool pacing = vsync && !vrr && video["pacing"].toBool(old[2] == "1");
    auto display = video["display"].toString(old[0]);
#ifdef Q_OS_LINUX
    if (latency || vrr) display = "borderless";
#endif
    replace("--presentation", QStringLiteral("%1,%2,%3").arg(display).arg(int(vsync)).arg(int(pacing)));
    toggle("--ultra-low-latency", latency);
  }
  if (video.contains("input")) {
    const auto input = video["input"].toObject();
    auto update = [&](const QString &name, QString fallback, const QStringList &keys) {
      auto fields = option(name, fallback).split(',');
      if (fields.size() != keys.size()) return false;
      for (qsizetype n = 0; n < keys.size(); ++n) {
        const auto value = input[keys[n]];
        if (value.isUndefined()) continue;
        fields[n] = QString::number(value.isBool() ? int(value.toBool()) : value.toInt());
      }
      replace(name, fields.join(','));
      return true;
    };
    if (!update("--desktop", "0,0,0,0,0", {"absolute", "swapMouse", "reverse", "grab", "trackpad"}) ||
        !update("--pad", "0,1,0,1", {"swapPad", "forcePad", "background", "padMouse"})) return false;
  }
  if (video.contains("stats")) toggle("--stats", video["stats"].toBool());
  if (video.contains("muteHost")) toggle("--host-speakers", !video["muteHost"].toBool());
  if (video.contains("muteInactive")) toggle("--mute-inactive", video["muteInactive"].toBool());
  if (video.contains("optimize")) toggle("--optimize", video["optimize"].toBool());
  if (patch.contains("overlay")) toggle("--overlay", patch["overlay"].toBool());
  if (patch.contains("grayscale")) toggle("--grayscale", patch["grayscale"].toBool());
  args.swap(next);
  return true;
}
} // namespace StreamingQt::StreamSettings
