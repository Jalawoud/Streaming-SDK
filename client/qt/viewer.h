#pragma once
#include "streamsettings.h"
#include <QElapsedTimer>
#include <QCoreApplication>
#include <QTimer>
#include <QJsonArray>
#include <QProcess>
#include <QPointer>
#include <QRegularExpression>
#include <QUuid>
#include <functional>

namespace StreamingQt {

// The launcher owns this capability. No invokable, QML signal or command
// argument can supply approval, a stream address or a remote application.
struct ViewerHost {
  using Decision = std::function<void(bool)>;
  std::function<void(const QString &, Decision)> ask;
  std::function<void()> dismiss;
  std::function<bool(const QString &, const QString &, const QJsonObject &)> save;
};

struct ViewerFollowup {
  QString endpoint, identity, app, run;
  QStringList resume;
  QJsonObject patch;
  QElapsedTimer clock;
  bool live() const { return clock.isValid() && !clock.hasExpired(30000); }
};

class ViewerSession {
  QByteArray nonce, ticket;
  QJsonObject proposal;
  ViewerFollowup target;
  QElapsedTimer clock;
  bool ready = false, live = false, approved = false;

  static QString tr(const char *text) { return QCoreApplication::translate("ViewerSession", text); }
  static bool hookIdentity(const QString &id, const QJsonValue &digest) {
    static const QRegularExpression hook(R"(\Acore\.session-hooks(?:\.[A-Za-z0-9_-]+)*\z)");
    static const QRegularExpression image(R"(\A[0-9a-f]{64}\z)");
    return id.size() <= 160 && hook.match(id).hasMatch() &&
           (digest.isNull() || image.match(digest.toString()).hasMatch());
  }
  static QString source(const QString &id, const QString &digest) {
    return digest.isEmpty() ? tr("%1 (trusted native)").arg(id)
                            : tr("%1 (image %2)").arg(id, digest.left(16));
  }

  void hello(QProcess &child) {
    if (!ready || !live || !nonce.isEmpty() || child.state() != QProcess::Running) return;
    nonce = QUuid::createUuid().toString(QUuid::Id128).toLatin1();
    child.write("viewer hello " + nonce + '\n');
  }

  bool respond(QProcess &child, const QByteArray &command) {
    if (!live || child.state() != QProcess::Running || ticket.isEmpty()) return false;
    const auto line = "viewer " + ticket + ' ' + command + '\n';
    return child.write(line) == line.size();
  }

  bool valid(const QJsonObject &request) const {
    const auto op = request["op"].toString();
    static const QRegularExpression key(R"(\A[a-z][a-z0-9_-]{0,63}\z)");
    if (op == "access") {
      const auto scopes = request["scopes"].toArray();
      const auto fields = request["fields"].toArray();
      if ((request.size() != 2 && !(request.size() == 3 && request["fields"].isArray())) ||
          scopes.isEmpty() || scopes.size() > 16 || fields.size() > 16 ||
          (scopes.contains("visibility.change") && !scopes.contains("visibility.read")) ||
          (scopes.contains("ui.menu.action") && !scopes.contains("ui.menu.contribute")) ||
          (scopes.contains("ui.menu.activate") && !scopes.contains("ui.menu.read")) ||
          scopes.contains("fields.read") == fields.isEmpty()) return false;
      QStringList seen;
      for (const auto item : scopes) {
        const auto scope = item.toString();
        if (scope.isEmpty() || seen.contains(scope)) return false;
        seen << scope;
      }
      for (const auto item : fields) {
        const auto field = item.toObject();
        const auto contract = field["contract"].toString();
        const auto name = field["key"].toString();
        if (field.size() != 2 || !key.match(name).hasMatch() ||
            (contract != "video-filter/1" && contract != "video-draw/1" && contract != "video-pacing/1") ||
            seen.contains(contract + "/" + name)) return false;
        seen << contract + "/" + name;
      }
      return true;
    }
    if (op == "controller") {
      const bool sticks = request.contains("deadzone"), motors = request.contains("rumble");
      const int radius = request["deadzone"].toInt(-1), percent = request["rumble"].toInt(-1);
      return (sticks || motors) && request.size() == 1 + int(sticks) + int(motors) &&
             (!sticks || (0 <= radius && radius <= 25)) &&
             (!motors || (0 <= percent && percent <= 100));
    }
    if (op == "activate") {
      static const QRegularExpression plain(R"(\A[\p{L}\p{N} _.+!?,()-]+\z)");
      const auto label = request["label"].toString();
      return request.size() == 4 && hookIdentity(request["owner"].toString(), request["image"]) &&
             label.size() <= 96 && label.toUtf8().size() <= 96 && label.trimmed() == label &&
             plain.match(label).hasMatch();
    }
    if (op == "set") {
      static const QRegularExpression owner(R"(\Acore\.[a-z][A-Za-z0-9_.-]{0,63}\z)");
      const auto value = request["value"];
      static const QRegularExpression controls(R"([\p{Cc}\p{Cf}])");
      return request.size() == 4 && owner.match(request["owner"].toString()).hasMatch() &&
             key.match(request["key"].toString()).hasMatch() &&
             (value.isBool() || value.isDouble() ||
              (value.isString() && value.toString().toUtf8().size() <= 128 &&
               !controls.match(value.toString()).hasMatch()));
    }
    if (op == "disconnect") return request.size() == 1;
    if (target.resume.isEmpty()) return false;
    if (op == "end") return request.size() == 1;
    if (op != "settings" && op != "reconnect") return false;
    auto flags = target.resume.mid(1);
    return request.size() == 2 && StreamSettings::applyArgs(flags, request["patch"].toObject());
  }

  QString question(const QString &id, const QString &digest) const {
    const auto op = proposal["op"].toString();
    auto text = tr("Request from %1\n").arg(source(id, digest));
    if (op == "access") {
      QStringList list;
      for (const auto value : proposal["scopes"].toArray()) {
        const auto key = value.toString();
        if (key == "visibility.read") list << tr("read graph visibility");
        else if (key == "visibility.change") list << tr("change graph visibility");
        else if (key == "stream.read") list << tr("read requested bitrate, V-Sync and VRR mode");
        else if (key == "navigation.menu")
          list << tr("use player one's Start+Y to open its menu and receive D-pad, A and B actions only while its menu has focus");
        else if (key == "controller.activity")
          list << tr("read player one's stick movement in 5% steps while this viewer has focus");
        else if (key == "metrics.audio") list << tr("read audio buffer measurements");
        else if (key == "video.samples") list << tr("read 64 x 36 snapshots of incoming video up to 20 times per second, which may show private content");
        else if (key == "audio.samples") list << tr("read short samples of decoded game audio, which may include voices");
        else if (key == "audio.mix") list << tr("reduce or mute game audio, adjust stereo balance and blend channels to mono");
        else if (key == "metrics.pacing") list << tr("read frame pacing measurements");
        else if (key == "ui.menu.contribute") list << tr("share a text row with approved menu plugins");
        else if (key == "ui.menu.action") list << tr("receive confirmed selections of its row");
        else if (key == "ui.menu.read") list << tr("read menu labels and contributor names");
        else if (key == "ui.menu.activate") list << tr("request confirmation for menu selections");
        else if (key == "fields.read") {
          QStringList fields;
          for (const auto item : proposal["fields"].toArray()) {
            const auto field = item.toObject();
            fields << field["contract"].toString() + " / " + field["key"].toString();
          }
          if (fields.isEmpty() || fields.size() > 16) return {};
          list << tr("read plugin settings (%1)").arg(fields.join(", "));
        }
        else return {};
      }
      if (list.isEmpty() || list.size() > 16) return {};
      return text + tr("Allow this plugin to %1 during this playback?").arg(list.join(", "));
    }
    if (op == "controller") {
      QStringList limits;
      if (proposal.contains("deadzone"))
        limits << tr("Ignore movement within %1% of each stick's center.").arg(proposal["deadzone"].toInt());
      if (proposal.contains("rumble"))
        limits << tr("Limit future rumble and trigger vibration to %1% of their strength.").arg(proposal["rumble"].toInt());
      return text + limits.join("\n") +
          tr("\nApply these limits to player one's supported controller while this viewer has focus? "
             "They end with this plugin or playback.");
    }
    if (op == "activate") {
      return text + tr("Send one menu selection to %1?\nPlugin label: “%2”")
          .arg(source(proposal["owner"].toString(), proposal["image"].toString()),
               proposal["label"].toString());
    }
    if (op == "set") {
      const auto value = proposal["value"];
      return text + tr("Save and apply %1 = %2 in %3? This also changes future streams.")
          .arg(proposal["key"].toString(),
               value.isBool() ? (value.toBool() ? tr("on") : tr("off")) : value.toVariant().toString(),
               proposal["owner"].toString());
    }
    if (op == "disconnect") return text + tr("Disconnect this viewer? The game will keep running.");
    text += tr("Game %1 on %2\n").arg(target.app, target.endpoint);
    if (op == "end")
      return text + tr("Disconnect and end the game on the remote PC? Unsaved progress may be lost.");
    QStringList changes;
    const auto patch = proposal.value("patch").toObject();
    auto describe = [&](const QJsonObject &fields) {
      for (auto i = fields.begin(); i != fields.end(); ++i) {
        if (i->isObject()) continue;
        changes << i.key() + " = " + (i->isBool() ? (i->toBool() ? tr("on") : tr("off"))
                                                   : i->toVariant().toString());
      }
    };
    describe(patch);
    describe(patch["video"].toObject());
    if (changes.isEmpty()) return {};
    text += changes.join(", ") + "\n";
    return text + (op == "reconnect"
        ? tr("Save these game settings and reconnect to the same game now?")
        : tr("Save these game settings? Visibility applies now. Other settings apply on the next connection."));
  }

  void clear() {
    ticket.clear();
    proposal = {};
    approved = false;
    clock.invalidate();
  }

public:
  void start(ViewerFollowup context) {
    *this = ViewerSession();
    target = std::move(context);
  }
  void connected(QProcess &child) {
    live = true;
    hello(child);
  }
  void stop(ViewerHost &host, QProcess &child) {
    if (live && !nonce.isEmpty() && child.state() == QProcess::Running)
      child.write("viewer revoke\n");
    live = false;
    nonce.clear();
    clear();
    if (host.dismiss) host.dismiss();
  }

  // A proposal is an authenticated notification from this child only.
  // Confirming it produces one answer. Effects require a distinct commit
  // from the still-current hook, after rechecking cancellation.
  void receive(const QByteArray &line, ViewerHost &host, QProcess &child, ViewerFollowup &next) {
    if (!host.ask || child.state() != QProcess::Running) return;
    if (line == "ui-viewer-ready") {
      ready = true;
      hello(child);
      return;
    }
    if (!live || nonce.isEmpty()) return;
    const QByteArray ask = "ui-viewer-ask " + nonce + ' ', commit = "ui-viewer-commit " + nonce + ' ';
    if (line.startsWith(ask)) {
      if (!ticket.isEmpty()) return;
      const auto body = QJsonDocument::fromJson(line.mid(ask.size())).object();
      const auto number = body["ticket"].toString().toLatin1();
      const auto id = body["id"].toString(), digest = body["digest"].toString();
      if (!number.toULongLong() || QByteArray::number(number.toULongLong()) != number) return;
      ticket = number;
      proposal = body["proposal"].toObject();
      const auto text = hookIdentity(id, body["digest"]) && valid(proposal)
          ? question(id, digest) : QString{};
      if (text.isEmpty()) {
        respond(child, "deny");
        clear();
        return;
      }
      clock.start();
      auto guard = QPointer<QProcess>(&child);
      auto current = [this, guard, key = nonce, number] {
        return guard && live && key == nonce && number == ticket;
      };
      QTimer::singleShot(29000, &child, [this, &host, guard, current] {
        if (!current()) return;
        respond(*guard, "deny");
        clear();
        if (host.dismiss) host.dismiss();
      });
      host.ask(text, [this, guard, current](bool yes) {
        if (!current() || approved) return;
        approved = yes && !clock.hasExpired(29000);
        if (!respond(*guard, approved ? "allow" : "deny") || !approved ||
            proposal["op"] == "access" || proposal["op"] == "set" ||
            proposal["op"] == "activate" || proposal["op"] == "controller") clear();
      });
    } else if (approved && line == commit + ticket && !clock.hasExpired(29000)) {
      const auto op = proposal["op"].toString();
      const auto patch = proposal.value("patch").toObject();
      bool ok = valid(proposal);
      if (ok && !patch.isEmpty())
        ok = host.save && host.save(target.endpoint, target.app, patch);
      const bool close = ok && op != "settings";
      const bool sent = respond(child, ok ? "applied" : "deny");
      clear();
      if (!sent || !close) return;
      if (op == "reconnect" || op == "end") {
        next = target;
        next.patch = patch;
        next.clock.start();
      }
      live = false;
      child.closeWriteChannel();
    }
  }
};

} // namespace StreamingQt
