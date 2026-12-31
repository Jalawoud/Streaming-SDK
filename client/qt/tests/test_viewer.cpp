#include <qt/client.h>
#include <QtTest>
#include <cstdio>

// Run the actual QProcess launcher against a deterministic, local companion.
// No sockets, live games or installed profiles are used.
using StreamingQt::ClientBridge;
namespace {
QByteArray readLine() {
  char data[128];
  return std::fgets(data, sizeof(data), stdin) ? QByteArray(data).trimmed() : QByteArray();
}
void print(const QByteArray &line) {
  std::puts(line.constData());
  std::fflush(stdout);
}
int companion(const QStringList &args) {
  const auto scenario = qgetenv("VIEWER_CASE");
  QFile trace(qEnvironmentVariable("VIEWER_TRACE"));
  if (!trace.open(QFile::ReadWrite | QFile::Append)) return 11;
  if (!trace.seek(0)) return 21;
  const bool after = trace.readAll().contains("stream ");
  trace.write(args.join(' ').toUtf8() + '\n');
  trace.close();
  if (args.first() == "ui-library-v3") {
    const bool stale = after && scenario == "stale";
    const QByteArray stamp(64, stale ? 'b' : 'a');
    const auto id = after && scenario == "another" ? "62" : "61";
    const auto game = after && scenario == "gone" ? "0" : "3";
    print(QByteArray("host ") + id + " 5043 0\nmeta " + game + " 47984 1 0    \nrun " +
          stamp + "\n3 1 41");
    return 0;
  }
  if (args.first() == "ui-quit-session-v1")
    return args.mid(1) == QStringList{"192.0.2.4", "3", "61"} ? 0 : 12;
  if (args.first() != "stream") return 13;
  if (after) {
    print("live media connection started");
    return args.contains("--resume") && args.contains("--bitrate=23500") &&
           !args.contains("--launch") && !args.contains("--bitrate=20000") ? 0 : 14;
  }
  print("ui-viewer-ready\nlive media connection started");
  const auto greeting = readLine();
  if (!greeting.startsWith("viewer hello ") || greeting.size() != 45) return 15;
  const auto key = greeting.right(32);
  QJsonObject ask{{"op", "end"}};
  if (scenario == "disconnect") ask["op"] = "disconnect";
  if (scenario == "access" || scenario.startsWith("access-")) ask = {{"op","access"},{"scopes",QJsonArray{"visibility.read","metrics.audio"}}};
  if (scenario == "eq-access")
    ask = {{"op","access"},{"scopes",QJsonArray{"audio.levels","audio.equalizer"}}};
  if (scenario == "audio-access")
    ask = {{"op","access"},{"scopes",QJsonArray{"audio.samples","audio.mix"}}};
  if (scenario == "video-access")
    ask = {{"op","access"},{"scopes",QJsonArray{"video.samples","video.monochrome","video.frame.read","video.frame.write","video.frame.transform","video.frame.generate"}}};
  if (scenario == "bad-video-scope")
    ask = {{"op","access"},{"scopes",QJsonArray{"video.capture"}}};
  if (scenario == "bad-audio-scope")
    ask = {{"op","access"},{"scopes",QJsonArray{"audio.device"}}};
  if (scenario == "navigation") ask = {{"op","access"},{"scopes",QJsonArray{"navigation.menu","navigation.buttons","navigation.capture"}}};
  if (scenario == "legacy-menu" || scenario == "protected-menu" || scenario == "bad-focus")
    ask = {{"op","access"},{"scopes",QJsonArray{"navigation.menu"}}};
  if (scenario == "controller-activity")
    ask = {{"op","access"},{"scopes",QJsonArray{"controller.activity"}}};
  if (scenario == "players-access")
    ask = {{"op","access"},{"scopes",QJsonArray{"controller.players"}}};
  if (scenario == "player" || scenario == "player-observe" || scenario == "player-deadzone" ||
      scenario == "player-rumble" || scenario.startsWith("bad-player")) {
    ask = {{"op","player"},{"player",2},{"observe",true},{"deadzone",11},{"rumble",40}};
    if (scenario == "player-observe") { ask.remove("deadzone"); ask.remove("rumble"); }
    if (scenario == "player-deadzone") { ask["observe"] = false; ask.remove("rumble"); }
    if (scenario == "player-rumble") { ask["observe"] = false; ask.remove("deadzone"); }
    if (scenario == "bad-player-slot") ask["player"] = 17;
    if (scenario == "bad-player-rumble") ask["rumble"] = 101;
    if (scenario == "bad-player-observe") ask["observe"] = "yes";
  }
  if (scenario == "controller" || scenario.startsWith("bad-controller")) {
    ask = {{"op","controller"},{"deadzone",10},{"rumble",40}};
    if (scenario == "bad-controller-target") ask["slot"] = 2;
    if (scenario == "bad-controller-rumble") ask["rumble"] = 101;
    if (scenario == "bad-controller-radius") ask["deadzone"] = 26;
    if (scenario == "bad-controller-float") ask["rumble"] = 3.5;
    if (scenario == "bad-controller-access")
      ask = {{"op","access"},{"scopes",QJsonArray{"feedback.attenuate"}}};
  }
  if (scenario == "menu-access")
    ask = {{"op","access"},{"scopes",QJsonArray{"ui.menu.contribute","ui.menu.action","ui.menu.read","ui.menu.activate"}}};
  if (scenario == "surface-access")
    ask = {{"op","access"},{"scopes",QJsonArray{"ui.surface.contribute","ui.surface.action","ui.surface.read","ui.surface.activate"}},
           {"fields",QJsonArray{}},{"surface","tools"}};
  if (scenario == "bad-surface-access")
    ask = {{"op","access"},{"scopes",QJsonArray{"ui.menu.read"}},{"fields",QJsonArray{}},{"surface","tools"}};
  if (scenario == "bad-ui-scope")
    ask = {{"op","access"},{"scopes",QJsonArray{"ui.menu.activate"}}};
  if (scenario == "selection" || scenario == "selection-surface" || scenario.startsWith("bad-menu")) {
    ask = {{"op","activate"},{"owner","core.session-hooks.sample"},{"image",QString(64,'b')},{"label","Toggle dot"}};
    if (scenario == "selection-surface") ask["surface"] = "tools";
    if (scenario == "bad-menu-image") ask["image"] = "123";
    if (scenario == "bad-menu-label") ask["label"] = "Clickable\nEnd the game";
    if (scenario == "bad-menu-direction") ask["label"] = QString("Spoof") + QChar(0x202e);
    if (scenario == "bad-menu-command") ask["command"] = "end";
  }
  if (scenario == "fields" || scenario == "transfer")
    ask = {{"op","access"},{"scopes",QJsonArray{"stream.read","fields.read"}},
           {"fields",QJsonArray{QJsonObject{{"contract","video-filter/1"},{"key","brightness"}}}}};
  if (scenario == "video-transfer") ask = {{"op","confirm-video-transfer"}};
  if (scenario == "transfer") ask["combinations"] = QJsonArray{"send-fields"};
  if (scenario == "navigation-send" || scenario == "bad-combination" || scenario == "bad-duplicate")
    ask = {{"op","access"},{"scopes",QJsonArray{"navigation.menu"}},{"fields",QJsonArray{}},
           {"combinations",scenario == "bad-combination" ? QJsonArray{"unknown"} :
              scenario == "bad-duplicate" ? QJsonArray{"send-navigation","send-navigation"} : QJsonArray{"send-navigation"}}};
  if (scenario == "bad-read")
    ask = {{"op","access"},{"scopes",QJsonArray{"fields.read"}},
           {"fields",QJsonArray{QJsonObject{{"contract","video-filter/1"},{"key","bright\nness"}}}}};
  if (scenario == "bad-scope")
    ask = {{"op","access"},{"scopes",QJsonArray{"visibility.change"}}};
  if (scenario == "set" || scenario == "bad-field")
    ask = {{"op","set"},{"owner","core.video-filter.meter"},{"key","brightness"},
           {"value",scenario == "set" ? QJsonValue(175) : QJsonValue("malformed\nlabel")}};
  if (scenario == "reconnect" || scenario == "settings" || scenario == "invalid" || scenario == "write-error")
    ask = {{"op", scenario == "settings" ? "settings" : "reconnect"},
           {"patch", QJsonObject{{"video", QJsonObject{{"kbps", scenario == "invalid" ? -1 : 23500}}}}}};
  if (scenario == "horizon")
    ask = {{"op", "horizon"}, {"horizon_us", 12000},
           {"approved", QJsonObject{{"min", 2000}, {"max", 20000}}}};
  QJsonObject request{{"ticket", "1"}, {"id","core.session-hooks.example"},
                      {"digest", QString(64,'a')}, {"proposal",ask}};
  if (scenario == "access-digest") request["digest"] = QString(64, 'b');
  if (scenario == "access-provider") request["id"] = "core.session-hooks.other";
  if (scenario == "access-scope") {
    ask["scopes"] = QJsonArray{"visibility.read"};
    request["proposal"] = ask;
  }
  if (scenario == "protected-menu") request["protect_gamepad"] = true;
  if (scenario == "bad-focus") request["protect_gamepad"] = "true";
  auto json = QJsonDocument(request).toJson(QJsonDocument::Compact);
  print("ui-viewer-ask invalid " + json); // another process/session
  print("ui-viewer-ask " + key + ' ' + json);
  auto reply = readLine();
  if (scenario == "deny" || scenario.startsWith("access-") || scenario == "invalid" || scenario.startsWith("bad-")) {
    print("ui-viewer-commit " + key + " 1"); // no authorization
    return reply == "viewer 1 deny" ? 0 : 16;
  }
  if (scenario == "protected-menu") return reply == "viewer 1 allow-focus" ? 0 : 26;
  if (reply != "viewer 1 allow") return 17;
  if (scenario == "legacy-menu") return 0;
  if (scenario == "navigation-send" || scenario == "video-transfer") return 0;
  if (scenario == "transfer") {
    request["ticket"] = "2";
    request["proposal"] = QJsonObject{{"op","confirm-settings-transfer"},{"fields",ask.value("fields")}};
    print("ui-viewer-ask " + key + ' ' + QJsonDocument(request).toJson(QJsonDocument::Compact));
    return readLine() == "viewer 2 allow" ? 0 : 25;
  }
  if (scenario == "selection" || scenario == "selection-surface" || scenario == "controller") {
    // Selection is only an answer. No later stream commit for that ticket.
    print("ui-viewer-commit " + key + " 1");
    request["ticket"] = "2";
    print("ui-viewer-ask " + key + ' ' + QJsonDocument(request).toJson(QJsonDocument::Compact));
    return readLine() == "viewer 2 deny" ? 0 : 22;
  }
  if (scenario == "eq-access" || scenario == "audio-access" || scenario == "video-access") return 0;
  if (scenario == "controller-activity") return 0;
  if (scenario == "players-access" || scenario.startsWith("player")) return 0;
  if (scenario == "access" || scenario == "navigation" || scenario == "set" || scenario == "fields" || scenario == "menu-access" || scenario == "surface-access") return 0;
  print("ui-viewer-commit " + key + " 2"); // wrong outstanding ticket
  if (scenario == "abandoned") return 0;
  print("ui-viewer-commit " + key + " 1");
  const auto applied = readLine();
  if (scenario == "write-error") return applied == "viewer 1 deny" ? 0 : 18;
  if (applied != "viewer 1 applied") return 19;
  if (scenario == "settings" || scenario == "horizon") return 0;
  return readLine().isEmpty() ? 0 : 20;
}
} // namespace

class ViewerTest : public QObject {
  Q_OBJECT
private slots:
  void rememberOnlyAccess() {
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    QSettings::setDefaultFormat(QSettings::IniFormat);
    QSettings::setPath(QSettings::IniFormat, QSettings::UserScope, dir.path());
    QCoreApplication::setOrganizationName("ViewerPermissionTest");
    int prompts = 0;
    for (auto scenario : {"access", "access", "fields", "transfer", "transfer", "disconnect", "disconnect",
                          "legacy-menu", "protected-menu", "protected-menu", "legacy-menu", "bad-focus"}) {
      qputenv("VIEWER_TRACE", dir.filePath(QString::number(prompts) + "-" + scenario).toUtf8());
      qputenv("VIEWER_CASE", scenario);
      ClientBridge bridge(QCoreApplication::applicationFilePath(), dir.path());
      bridge.installViewerHost({[&](const QString &text, StreamingQt::ViewerHost::Decision answer) {
        if (QByteArray(scenario) == "protected-menu") {
          QCOMPARE(prompts, 9);
          QVERIFY(text.contains("pauses player one") && text.contains("Start+Y goes back"));
        }
        if (QByteArray(scenario) == "legacy-menu") QVERIFY(!text.contains("pauses player one"));
        if (QByteArray(scenario) == "transfer") {
          QVERIFY(text.contains("192.0.2.4") && text.contains("brightness"));
          QVERIFY(!text.contains("Remember this approval"));
          QVERIFY(text.contains(prompts % 2 == 0 ? "Separate confirmation" : "Allow this combination"));
        }
        ++prompts;
        answer(true);
      }, {}, {}, true});
      QSignalSpy done(&bridge, &ClientBridge::done);
      QVERIFY(bridge.run("ui-library-v3", "192.0.2.4", {}));
      QVERIFY(done.wait());
      QVERIFY(done.takeFirst().first().toBool());
      QVERIFY(bridge.run("stream", "192.0.2.4", {"3", "--resume","--bitrate=20000"}));
      QVERIFY(done.wait());
      QVERIFY(done.takeFirst().first().toBool());
    }
    QCOMPARE(prompts, 10);
  }

  void savedAccessRequiresExplicitConsent() {
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    QSettings::setDefaultFormat(QSettings::IniFormat);
    for (auto scope : {QSettings::UserScope, QSettings::SystemScope})
      QSettings::setPath(QSettings::IniFormat, scope, dir.path());
    QCoreApplication::setOrganizationName("ViewerConsentTest");
    QSettings profile;
    profile.setFallbacksEnabled(false);
    QVERIFY(QDir::fromNativeSeparators(profile.fileName()).startsWith(dir.path() + '/'));
    int launches = 0;
    auto request = [&](bool approve, int expectedPrompts,
                       const char *scenario = "access-denied", const QString &endpoint = "192.0.2.4") {
      qputenv("VIEWER_TRACE", dir.filePath(QString::number(++launches)).toUtf8());
      qputenv("VIEWER_CASE", approve ? "access" : scenario);
      int prompts = 0;
      ClientBridge bridge(QCoreApplication::applicationFilePath(), dir.path());
      bridge.installViewerHost({[&](const QString &text, StreamingQt::ViewerHost::Decision answer) {
        QVERIFY(text.contains("Remember this approval"));
        ++prompts;
        answer(approve);
      }, {}, {}, true});
      QSignalSpy done(&bridge, &ClientBridge::done);
      QVERIFY(bridge.run("ui-library-v3", endpoint, {}));
      QVERIFY(done.wait());
      QVERIFY(done.takeFirst().first().toBool());
      QVERIFY(bridge.run("stream", endpoint, {"3", "--resume", "--bitrate=20000"}));
      QVERIFY(done.wait());
      QCOMPARE(prompts, expectedPrompts);
      QVERIFY(done.takeFirst().first().toBool());
    };
    request(false, 1);
    QVERIFY(profile.allKeys().isEmpty());
    request(true, 1);
    QCOMPARE(profile.allKeys().size(), 1);
    const auto key = profile.allKeys().first();
    QVERIFY(key.startsWith("viewerPermissions/v1/"));
    request(true, 0);
    for (const auto *changed : {"access-digest", "access-provider", "access-scope"})
      request(false, 1, changed);
    request(false, 1, "access-denied", "192.0.2.5");
    profile.setValue(key, QStringLiteral("true")); // INI round-trip
    request(true, 0);
    for (const auto &invalid : QVariantList{false, 1, "1", "yes", "TRUE", "true ",
                                            QByteArray("true"), QStringList{"true"}}) {
      profile.setValue(key, invalid);
      request(false, 1);
      QCOMPARE(profile.value(key), invalid);
    }
    profile.remove(key);
    QSettings inherited(QSettings::IniFormat, QSettings::UserScope, profile.organizationName());
    inherited.setValue(key, true);
    QVERIFY(QSettings().value(key).toBool());
    request(false, 1);
    QVERIFY(!profile.contains(key));
  }

  void effects_data() {
    QTest::addColumn<QByteArray>("scenario");
    for (const auto *s : {"access", "navigation", "video-transfer", "navigation-send", "bad-combination", "bad-duplicate", "fields", "set", "bad-field", "settings", "reconnect", "disconnect", "end", "deny",
                          "eq-access", "audio-access", "bad-audio-scope", "video-access", "bad-video-scope",
                          "controller-activity", "players-access", "player", "player-observe", "player-deadzone", "player-rumble",
                          "bad-player-slot", "bad-player-rumble", "bad-player-observe",
                          "controller", "bad-controller-target", "bad-controller-rumble",
                          "bad-controller-radius", "bad-controller-float", "bad-controller-access",
                          "menu-access", "surface-access", "bad-surface-access", "selection", "selection-surface", "bad-ui-scope", "bad-menu-image", "bad-menu-label", "bad-menu-direction", "bad-menu-command",
                          "bad-read", "bad-scope", "invalid", "write-error", "horizon", "abandoned", "another", "gone", "stale"})
      QTest::newRow(s) << QByteArray(s);
  }

  void effects() {
    QFETCH(QByteArray,scenario);
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    qputenv("VIEWER_TRACE", dir.filePath("trace").toUtf8());
    qputenv("VIEWER_CASE", scenario);
    const QString endpoint = "192.0.2.4";
    int prompts = 0, writes = 0;
    ClientBridge bridge(QCoreApplication::applicationFilePath(), dir.path());
    bridge.installViewerHost({
      [&](const QString &text, StreamingQt::ViewerHost::Decision done) {
        ++prompts;
        QVERIFY(text.contains("core.session-hooks.example"));
        if (scenario == "video-transfer") QVERIFY(text.contains("compressed video") && text.contains("192.0.2.4"));
        if (scenario == "navigation-send") QVERIFY(text.contains("menu button presses to 192.0.2.4"));
        if (scenario == "end") QVERIFY(text.contains("end the game"));
        if (scenario == "disconnect") QVERIFY(text.contains("keep running"));
        if (scenario == "settings" || scenario == "reconnect") QVERIFY(text.contains("23500"));
        if (scenario == "horizon") QVERIFY(text.contains("12000") && text.contains("2000") && text.contains("20000") && text.contains("queue horizon"));
        if (scenario == "fields") QVERIFY(text.contains("bitrate") && text.contains("video-filter/1 / brightness"));
        if (scenario == "navigation") {
          QVERIFY(text.contains("Start+Y") && text.contains("menu has focus"));
          QVERIFY(text.contains("including during gameplay") && text.contains("pause player one's controller"));
        }
        if (scenario == "controller-activity") QVERIFY(text.contains("stick movement") && text.contains("5%"));
        if (scenario == "players-access") QVERIFY(text.contains("additional players") && text.contains("player-specific"));
        if (scenario == "player") {
          QVERIFY(text.contains("player 2") && text.contains("11%") && text.contains("40%"));
          QVERIFY(text.contains("only to player 2"));
        }
        if (scenario == "player-observe") QVERIFY(text.contains("Read player 2's stick movement"));
        if (scenario == "player-deadzone") QVERIFY(text.contains("11%") && !text.contains("rumble"));
        if (scenario == "player-rumble") QVERIFY(text.contains("40%") && !text.contains("Read player 2's"));
        if (scenario == "controller") {
          QVERIFY(text.contains("10%") && text.contains("40%"));
          QVERIFY(text.contains("player one") && text.contains("rumble"));
        }
        if (scenario == "access") QVERIFY(!text.contains("voices") && !text.contains("mute game audio"));
        if (scenario == "video-access") QVERIFY(text.contains("64 x 36") && text.contains("private content") && text.contains("monochrome") && text.contains("replace") && text.contains("frame"));
        if (scenario == "eq-access") {
          QVERIFY(text.contains("bass") && text.contains("peak and RMS") && text.contains("mute game audio"));
          QVERIFY(!text.contains("voices"));
        }
        if (scenario == "audio-access") QVERIFY(text.contains("voices") && text.contains("mute game audio"));
        if (scenario == "menu-access") {
          QVERIFY(text.contains("share a text row") && text.contains("receive confirmed selections"));
          QVERIFY(text.contains("read menu labels") && text.contains("request confirmation"));
        }
        if (scenario == "surface-access") QVERIFY(text.contains("named “tools” surface"));
        if (scenario == "selection") {
          QVERIFY(text.contains("core.session-hooks.sample") && text.contains("Toggle dot"));
          QVERIFY(text.contains(QString(16, 'a')) && text.contains(QString(16, 'b')));
        }
        if (scenario == "selection-surface") QVERIFY(text.contains("surface “tools”") && text.contains("Toggle dot"));
        if (scenario == "set") QVERIFY(text.contains("core.video-filter.meter") && text.contains("brightness = 175"));
        done(scenario != "deny" && prompts == 1);
      }, {},
      [&](const QString &ep, const QString &app, const QJsonObject &patch) {
        ++writes;
        return ep == endpoint && app == "3" && patch["video"].toObject()["kbps"] == 23500
            && scenario != "write-error";
      }});
    QSignalSpy done(&bridge, &ClientBridge::done), logs(&bridge, &ClientBridge::videoOutput);
    QVERIFY(bridge.run("ui-library-v3", endpoint, {}));
    QVERIFY(done.wait());
    QVERIFY(done.takeFirst().first().toBool());
    QVERIFY(bridge.run("stream", endpoint, {"3", "--resume","--bitrate=20000"}));
    QVERIFY(done.wait());
    QCOMPARE(done.takeFirst().first().toBool(),
             scenario != "another" && scenario != "gone" && scenario != "stale");
    QCOMPARE(prompts, scenario == "invalid" || scenario.startsWith("bad-") ? 0 :
             scenario == "selection" || scenario == "selection-surface" || scenario == "controller" ? 2 : 1);
    QCOMPARE(writes, scenario == "settings" || scenario == "reconnect" || scenario == "write-error" ? 1 : 0);
    QFile trace(dir.filePath("trace"));
    QVERIFY(trace.open(QFile::ReadOnly));
    auto commands = trace.readAll();
    QCOMPARE(commands.count("ui-quit-session-v1 "), scenario == "end" ? 1 : 0);
    QCOMPARE(commands.count("stream "), scenario == "reconnect" ? 2 : 1);
    QCOMPARE(commands.count("ui-library-v3 "),
             scenario == "reconnect" || scenario == "end" || scenario == "another" ||
             scenario == "gone" || scenario == "stale" ? 2 : 1);
    for (const auto &log : logs) QVERIFY(!log.at(1).toByteArray().contains("ui-viewer-"));
  }
};

int main(int argc,char **argv) {
  QCoreApplication app(argc,argv);
  const auto args = app.arguments().mid(1);
  if (!args.isEmpty() && !qgetenv("VIEWER_TRACE").isEmpty()) return companion(args);
  ViewerTest test;
  return QTest::qExec(&test,argc,argv);
}

#include "test_viewer.moc"
