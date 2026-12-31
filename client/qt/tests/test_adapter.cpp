#include <qt/artwork.h>
#include <qt/client.h>
#include <qt/launcherscene.h>
#include <qt/launcheractions.h>
#include <qt/paddevices.h>
#include <qt/sceneprotocol.h>
#include <QLibraryInfo>
#include <QPointer>
#include <QStandardPaths>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QtTest>
#include <cstdio>
#include <type_traits>

using StreamingQt::ClientBridge;

class AdapterTest : public QObject {
  Q_OBJECT
private slots:
  void isolatedWakeAvailability() {
    using namespace StreamingQt::SceneProtocol;
    const QVariantMap saved{{"mac", "02:12:34:56:78:9a"}, {"id", "private"}, {"httpsPort", 47984},
                            {"game", "42"}, {"sleep", true}, {"canWake", true}};
    const auto message = publicPcInfo(saved, true);
    QCOMPARE(message, (QJsonObject{{"game", "42"}, {"sleep", true}, {"canWake", true}}));
    const auto view = scenePcInfo(message);
    QCOMPARE(view.size(), 4);
    QCOMPARE(view.value("mac").metaType().id(), int(QMetaType::Bool));
    QVERIFY(view.value("mac").toBool() && view.value("canWake").toBool());
    QCOMPARE(view.value("game").toString(), "42");
    QVERIFY(view.value("sleep").toBool());
    const auto unavailable = scenePcInfo(publicPcInfo(saved, false));
    QVERIFY(unavailable.contains("canWake") && !unavailable.value("canWake").toBool());
    QVERIFY(!unavailable.contains("mac"));
    QVERIFY(scenePcInfo({}).isEmpty());
    for (auto bad : QJsonArray{"true", 1, QJsonObject{}, QJsonValue::Null}) {
      QVERIFY(scenePcInfo({{"canWake", bad}, {"mac", "address"}, {"id", "private"},
                           {"game", QJsonObject{}}, {"sleep", "yes"}}).isEmpty());
    }
    QCOMPARE(publicPcInfo({{"game", 1}, {"sleep", "true"}}, false),
             (QJsonObject{{"canWake", false}}));
  }

  void libraryViewScope() {
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    const QString ep = "192.0.2.4";
    const QStringList scope{dir.filePath("review.json"), QString(64, 'a'), ep, "61", "3"};
    StreamingQt::LibraryView view;
    QVERIFY(!view.configure(scope.mid(0, 4)));
    QVERIFY(!view.configure(scope + QStringList{"3"}));
    QVERIFY(!view.configure(scope + QStringList{"bad\nkey"}));
    for (const auto &pair : QList<QPair<int, QString>>{{0, "relative"}, {1, "stale"},
                                                      {2, ""}, {3, "AB"}, {3, "1"}, {4, "0"}}) {
      auto wrong = scope;
      wrong[pair.first] = pair.second;
      QVERIFY(!view.configure(wrong));
    }
    QVERIFY(view.configure(scope));
    QVERIFY(!view.configure(scope));
    const QVariantMap row{{"appid", "3"}, {"name", "Game"}, {"running", false},
                          {"boxart", "/private/cache"}, {"fields", QVariantMap{{"Key", "private"}}}};
    const QVariantList games{row, QVariantMap{{"appid", "4"}, {"name", "Excluded"}}};
    QVERIFY(view.prepare("192.0.2.5", "61", games).isEmpty());
    QVERIFY(view.prepare(ep, "62", games).isEmpty());
    QVERIFY(view.prepare(ep, "61", {games.last()}).isEmpty());
    QVERIFY(view.prepare(ep, "61", {row, row}).isEmpty());
    QVERIFY(!view.pending());
    const QByteArray valid = R"([{"alias":"Hint","order":-1,"visible":true}])";
    for (const auto &bad : QList<QByteArray>{
             "[]", "{}", valid + "x", R"([{"alias":"Hint","order":-1,"visible":true,"appid":"4"}])",
             R"([{"alias":"Hint","order":0.5,"visible":true}])",
             R"([{"alias":"Hint","order":0,"visible":"yes"}])",
             R"([{"alias":"bad\u202e","order":0,"visible":false}])",
             valid + QByteArray(65536, ' ')}) {
      QCOMPARE(view.prepare(ep, "61", games), QByteArray(R"([{"running":false,"title":"Game"}])"));
      QVERIFY(view.pending());
      QVERIFY(view.prepare(ep, "61", games).isEmpty());
      QCOMPARE(view.finish(games, bad), games);
      QVERIFY(!view.pending());
    }
    QVERIFY(!view.prepare(ep, "61", games).isEmpty());
    const auto display = view.finish(games, valid);
    QCOMPARE(display.first().toMap().value("libraryView").toMap().value("alias").toString(), "Hint");
    QCOMPARE(display.last(), games.last());
    QCOMPARE(view.finish(games, valid), games);
  }
  void libraryViewMultipleApprovalsAndStaleTitle() {
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    const auto path = [&](int i) { return dir.filePath(QString::number(i) + ".json"); };
    const QStringList scope{"192.0.2.4", "61", "3"};
    const QStringList first{path(0), QString(64, 'a')};
    const QStringList second{path(1), QString(64, 'b')};
    StreamingQt::LibraryView view;
    QVERIFY(!view.configure(first + QStringList{"and"} + first + scope));
    QVERIFY(!view.configure(first + QStringList{"and", path(1), "bad"} + scope));
    auto approvals = first + QStringList{"and"} + second;
    for (int i = 2; i < 8; ++i) approvals << "and" << path(i) << QString(64, QChar('0' + i));
    QVERIFY(!view.configure(approvals + QStringList{"and", path(8), QString(64, '9')} + scope));
    QVERIFY(view.configure(approvals + scope));
    QCOMPARE(view.endpoint(), scope[0]);
    QCOMPARE(view.command(), (QStringList{"plugins", "peers-v1", "library"} + approvals));
    QVariantMap row{{"appid", "3"}, {"name", "First"}, {"running", false}};
    QVERIFY(!view.prepare(scope[0], scope[1], {row}).isEmpty());
    row["name"] = "Replaced";
    const QByteArray valid = R"([{"alias":"Old","order":-1,"visible":false}])";
    QCOMPARE(view.finish({row}, valid), QVariantList{row});
    QVERIFY(!view.pending());
    StreamingQt::LibraryView server;
    QVERIFY(server.configure(first + QStringList{"and", "61", "3"}));
    QCOMPARE(server.endpoint(), QString("and"));
  }
  void libraryViewCompletion() {
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    const QString ep = "192.0.2.4";
    for (const auto code : QByteArray("abcde")) {
      ClientBridge client(QCoreApplication::applicationFilePath(), dir.path());
      QVERIFY(client.configureLibraryView({dir.filePath("review.json"), QString(64, QLatin1Char(code)),
                                           ep, "61", "3"}));
      QVERIFY(client.metaObject()->indexOfMethod("configureLibraryView(QStringList)") < 0);
      QSignalSpy done(&client, &ClientBridge::done);
      QSignalSpy snapshot(&client, &ClientBridge::snapshot);
      QSignalSpy message(&client, &ClientBridge::message);
      QVERIFY(client.run("ui-library-v3", ep, {}));
      QVERIFY(done.wait(7500));
      QCOMPARE(done.size(), 1);
      QVERIFY(done.takeFirst().first().toBool());
      QCOMPARE(snapshot.size(), 1);
      const auto games = snapshot.takeFirst().at(1).toList();
      if (code == 'a')
        QCOMPARE(games.first().toMap().value("libraryView").toMap().value("alias").toString(), "Hint");
      else
        QCOMPARE(games, client.librarySnapshot().games);
      QVERIFY(!client.librarySnapshot().games.first().toMap().contains("libraryView"));
      QVERIFY(message.isEmpty());
      QVERIFY(client.run("stream", ep, {"3"}));
      QVERIFY(done.wait());
      QVERIFY(done.takeFirst().first().toBool());
    }
  }
  void launchActions() {
    QJsonObject request;
    StreamingQt::LauncherActions actions([&](const QJsonObject &msg) { request = msg; });
    QSignalSpy finished(&actions, &StreamingQt::LauncherActions::finished);
    QSignalSpy changed(&actions, &StreamingQt::LauncherActions::controllersChanged);
    QVERIFY(!actions.saveStream("192.0.2.4", {}, {{"traceDir", "/tmp"}}));
    QVERIFY(!actions.saveControllers({}));
    QVERIFY(actions.requestControllers());
    QVERIFY(!actions.requestControllers());
    QTRY_COMPARE(request.value("op"), "launcher.action/1");
    actions.receive({{"op", "launcher.controllersChanged/1"}, {"id", "untrusted"}});
    QVERIFY(changed.isEmpty());
    actions.receive({{"op", "launcher.controllersChanged/1"}});
    QCOMPARE(changed.size(), 1);
    QVERIFY(actions.busy());
    QVERIFY(finished.isEmpty());
    QVERIFY(!request.contains("owner"));
    const auto reply = QJsonObject{{"op", "launcher.reply/1"}, {"action", request["action"]},
                                   {"seq", request["seq"]}, {"ok", true}};
    auto stale = reply;
    stale["seq"] = 99;
    actions.receive(stale);
    stale = reply;
    stale["action"] = "wake";
    actions.receive(stale);
    QVERIFY(finished.isEmpty());
    QVERIFY(actions.busy());
    actions.receive(reply);
    QVERIFY(!actions.busy());
    actions.receive(reply);
    QCOMPARE(finished.size(), 1);
    QCOMPARE(finished.first()[0].toString(), "controllers");
    QVERIFY(finished.first()[1].toBool());
  }

  void scopedSettings() {
    using namespace StreamingQt::StreamSettings;
    for (auto bad : {QJsonObject{{"vrr", "1,0ms,9950,120,500,1"}},
                     QJsonObject{{"vrr", "1,8ms,9950,120,999,1"}},
                     QJsonObject{{"overlay", 1}}, QJsonObject{{"video", QJsonObject{}}},
                     QJsonObject{{"path", "/tmp"}}, QJsonObject{{"sandboxCorePlugins", false}}})
      QVERIFY(!validPatch(bad));
    for (auto bad : {QJsonObject{{"width", 1280}}, QJsonObject{{"width", 8192}, {"height", 8192}},
                     QJsonObject{{"kbps", 1000000}, {"codec", "av1"}},
                     QJsonObject{{"kbps", 19000}, {"codec", "pyrowave"}},
                     QJsonObject{{"codec", "h26410"}}, QJsonObject{{"fps", 15.2}},
                     QJsonObject{{"input", QJsonObject{{"grab", 3}}}},
                     QJsonObject{{"tracing", false}}, QJsonObject{{"decoder", "--profile=h264"}}})
      QVERIFY(!validPatch({{"video", bad}}));
    QStringList args{"--launch", "--mode=1280x720x60", "--bitrate=12000", "--profile=hevc",
                     "--vrr=0", "--presentation=windowed,1,0", "--ultra-low-latency",
                     "--mute-inactive", "--pad=0,0,0,1", "--library-host=6162"};
    const auto original = args;
    QVERIFY(!applyArgs(args, {{"video", QJsonObject{{"kbps", 2000000}}}}));
    QCOMPARE(args, original);
    const QJsonObject video{{"width", 1920}, {"height", 1080}, {"fps", 116}, {"kbps", 25000},
                            {"vsync", false}, {"hdr", true}, {"channels", 6}, {"decoder", "hardware"},
                            {"muteInactive", false}, {"input", QJsonObject{{"swapPad", true}}}};
    const QJsonObject patch{{"video", video}, {"overlay", true}, {"vrr", "1,8ms,9950,120,500,1"}};
    QVERIFY(applyArgs(args, patch));
    for (const auto *option : {"--launch", "--mode=1920x1080x116", "--bitrate=25000",
                               "--vrr=1,8ms,9950,120,500,1", "--channels=6", "--profile=hevc10-hdr",
                               "--decoder=hardware", "--pad=1,0,0,1", "--overlay", "--library-host=6162"})
      QCOMPARE(args.count(option), 1);
    QVERIFY(!args.contains("--ultra-low-latency"));
    QVERIFY(!args.contains("--mute-inactive"));
    QVERIFY(!args.contains("--bitrate=12000"));
    const auto once = args;
    QVERIFY(applyArgs(args, patch));
    QCOMPARE(args, once);
  }

  void proposedSettingsMatchDeclaredSchema() {
    using namespace StreamingQt::PluginWire;
    const QJsonArray specs{
      QJsonObject{{"key","compact"}, {"kind","boolean"}, {"label","Compact"},
                  {"help",""}, {"default",false}, {"choices",QJsonArray{}}},
      QJsonObject{{"key","theme"}, {"kind","choice"}, {"label","Theme"},
                  {"help",""}, {"default","light"}, {"choices",QJsonArray{"light","dark"}}},
      QJsonObject{{"key","rows"}, {"kind","integer"}, {"label","Rows"}, {"min",1}, {"max",6},
                  {"help",""}, {"default",3}, {"choices",QJsonArray{}}}};
    QJsonObject page{{"revision",QString(64, 'a')}, {"settings",specs}, {"invalid",false},
                     {"config",QJsonObject{{"compact",true}, {"theme","light"}, {"rows",3}}},
                     {"overridden",QJsonArray{"compact"}}};
    const QJsonObject expected{{"compact",false}, {"theme","dark"}, {"rows",6}};
    QCOMPARE(proposedConfig(page, {{"theme","dark"}, {"rows",6}}), expected);
    QVERIFY(page["config"].toObject()["compact"].toBool());
    for (const auto &bad : {QJsonObject{{"compact",1}}, QJsonObject{{"theme","other"}},
                            QJsonObject{{"rows",7}}, QJsonObject{{"rows",2.5}},
                            QJsonObject{{"unknown",false}}}) QVERIFY(proposedConfig(page, bad).isEmpty());
    page["revision"] = "expired";
    QVERIFY(proposedConfig(page, {}).isEmpty());
  }

  void gamepad() {
    using namespace StreamingQt::LauncherInput;
    static_assert(!std::is_copy_constructible_v<PadDevices>);
    QCOMPARE(stickDirection(0, 0, 0), 0u);
    QCOMPARE(stickDirection(19000, 0, 0), bit(Right));
    QCOMPARE(stickDirection(12000, 0, bit(Right)), bit(Right));
    QCOMPARE(stickDirection(9000, 0, bit(Right)), 0u);
    QCOMPARE(stickDirection(-20000, 22000, 0), bit(Down));
    QKeyEvent key(QEvent::KeyPress, Qt::Key_Enter, Qt::NoModifier);
    QCOMPARE(QByteArray(physicalMethod(&key)), QByteArray("keyboard"));
    PadRouter router;
    router.update(nullptr, {{42, "standard", bit(South)}}, true);
    router.update(nullptr, {}, false);
  }

  void packagedScene() {
    QTemporaryDir tmp;
    QVERIFY(tmp.isValid());
    const QDir dir(tmp.path());
    auto write = [&](const QString &name, const QByteArray &data) {
      QFile file(dir.filePath(name));
      return file.open(QIODevice::WriteOnly) && file.write(data) == data.size();
    };
    QVERIFY(StreamingQt::loadLauncherUi(dir).scene.isEmpty());
    const QByteArray binding = R"({"contract":"launcher-ui/1","id":"core.launcher-ui.demo","name":"Example"})";
    QVERIFY(write("launcher-ui.json", binding));
    QVERIFY(StreamingQt::loadLauncherUi(dir).scene.isEmpty());
    QVERIFY(write("Main.qml", "import QtQuick\nItem {}\n"));
    QVERIFY(write("demo.qrc", "<RCC><qresource><file>Main.qml</file></qresource></RCC>"));
    const auto rcc = QStandardPaths::findExecutable("rcc", {
      QLibraryInfo::path(QLibraryInfo::LibraryExecutablesPath),
      QLibraryInfo::path(QLibraryInfo::BinariesPath)});
    QVERIFY2(!rcc.isEmpty(), "Qt's resource compiler is required for the package test");
    const auto archive = dir.filePath("core.launcher-ui.demo.rcc");
    QCOMPARE(QProcess::execute(rcc, {"--binary", dir.filePath("demo.qrc"), "-o", archive}), 0);
    QVERIFY(write("launcher-ui.json", QByteArray(binding).replace("launcher-ui/1", "launcher-ui/2")));
    QVERIFY(StreamingQt::loadLauncherUi(dir).scene.isEmpty());
    QVERIFY(write("launcher-ui.json", binding));
    const auto ui = StreamingQt::loadLauncherUi(dir);
    QCOMPARE(ui.id, QString("core.launcher-ui.demo"));
    QCOMPARE(ui.scene, QUrl("qrc:/Main.qml"));
    QVERIFY(QFile::exists(":/Main.qml"));
    QVERIFY(QResource::unregisterResource(archive));
  }

  void cancelHelpers() {
    QTest::failOnWarning(QRegularExpression("QProcess: Destroyed while process.*"));
    QTemporaryDir root;
    QVERIFY(root.isValid());
    const auto exe = QCoreApplication::applicationFilePath();
    QPointer<QProcess> manager, previous, current;
    QElapsedTimer elapsed;
    int callbacks = 0;
    {
      StreamingQt::LauncherPlugins plugins(exe);
      StreamingQt::Artwork artwork(exe, root.path());
      plugins.run("state");
      manager = plugins.findChild<QProcess *>();
      QVERIFY(manager && manager->waitForStarted());
      artwork.reset("192.0.2.4", "61");
      artwork.queue("3");
      previous = artwork.findChild<QProcess *>();
      QVERIFY(previous && previous->waitForStarted());
      connect(&plugins, &StreamingQt::LauncherPlugins::changed, this, [&] { ++callbacks; });
      connect(&artwork, &StreamingQt::Artwork::ready, this, [&] { ++callbacks; });
      artwork.reset("192.0.2.4", "61");
      artwork.queue("3");
      current = artwork.findChild<QProcess *>();
      QVERIFY(current && current != previous);
      elapsed.start(); // close the second request even if it is still starting
    }
    QVERIFY(elapsed.elapsed() < 1500);
    QVERIFY(!manager && !previous && !current);
    QCOMPARE(callbacks, 0);
  }

  void standalone() {
    // No launcher, host, settings, installed plugins or external executable.
    QTemporaryDir dir;
    QVERIFY(dir.isValid());
    const auto exe = QCoreApplication::applicationFilePath();
    ClientBridge client(exe, dir.path());
    StreamingQt::Artwork artwork(exe, dir.path());
    QCOMPARE(client.diagnosticsDir(), dir.path());
    QVERIFY(client.calibration() && client.plugins());
    QSignalSpy done(&client, &ClientBridge::done);
    QSignalSpy video(&client, &ClientBridge::videoOutput);
    QSignalSpy snapshot(&client, &ClientBridge::snapshot);
    QSignalSpy connected(&client, &ClientBridge::appConnected);
    const QString ep = "192.0.2.4";
    QVERIFY(!client.run("stream", ep, {"3"}));
    QVERIFY(client.run("restore-library", ep, {}));
    QVERIFY(done.wait());
    QVERIFY(!done.takeFirst().first().toBool());
    QVERIFY(snapshot.isEmpty());

    QVERIFY(client.run("ui-library-v3", ep, {}));
    QVERIFY(done.wait());
    QVERIFY(done.takeFirst().first().toBool());
    QCOMPARE(snapshot.size(), 1);
    QCOMPARE(client.libraryIdentity(), QString("61"));
    QCOMPARE(client.librarySnapshot().games.size(), 1);
    QVERIFY(video.isEmpty());
    QVERIFY(!client.run("stream", "192.0.2.5", {"3"}));
    QVERIFY(client.run("stream", ep, {"3"}));
    QVERIFY(done.wait());
    QVERIFY(done.takeFirst().first().toBool());
    QCOMPARE(connected.size(), 1);
    QCOMPARE(connected.first().first().toString(), QString("3"));
    QVERIFY(!video.isEmpty());
  }
};

int main(int argc, char **argv) {
  QCoreApplication app(argc, argv);
  const auto args = app.arguments().mid(1);
  if (args.mid(0, 3) == QStringList{"plugins", "peers-v1", "library"}) {
    QFile input;
    if (args.size() != 5 || !input.open(stdin, QFile::ReadOnly) ||
        input.readAll() != R"([{"running":false,"title":"A"}])") return 1;
    std::fputs("private diagnostics\n", stderr);
    if (args.at(4).startsWith('d')) {
      QTimer::singleShot(12000, &app, &QCoreApplication::quit);
      return app.exec();
    }
    if (args.at(4).startsWith('b')) std::puts("invalid");
    if (args.at(4).startsWith('c')) std::puts(QByteArray(65536, ' ').constData());
    std::puts(R"([{"alias":"Hint","order":1,"visible":true}])");
    return args.at(4).startsWith('e') ? 1 : 0;
  }
  if (args == QStringList{"plugins", "manage", "state"} ||
      args == QStringList{"ui-cover-v2", "192.0.2.4", "3", "61"}) {
    QTimer::singleShot(5000, &app, &QCoreApplication::quit);
    return app.exec();
  }
  if (args.value(0) == "ui-library-v3") {
    if (args.mid(1) != QStringList{"192.0.2.4"}) return 1;
    std::puts("host 61 5043 1\nmeta 0 47984 1 0    \n3 0 41");
    return 0;
  }
  if (args.value(0) == "stream") {
    if (args.mid(1) != QStringList{"192.0.2.4", "3", "--library-host=61",
                                   "--launcher-pipe", "--managed-plugins"})
      return 1;
    std::puts("live media connection started");
    return 0;
  }
  AdapterTest test;
  return QTest::qExec(&test, argc, argv);
}

#include "test_adapter.moc"
