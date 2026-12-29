// Exercise the trusted display's table consumers against a real companion.
// All inputs and display transitions are synthetic. No SDL device is opened.
#include <qt/launcherscene.h>
#include <qt/padrouter.h>
#include <qt/sceneprotocol.h>
#include <qt/streamsettings.h>
#include <QGuiApplication>
#include <QTest>

using namespace StreamingQt;

class Receiver final : public QWindow {
  Q_OBJECT
public:
  QStringList events;
  Q_INVOKABLE QVariant routePadButton(QVariant family, QVariant button) {
    events.append(family.toString() + "/" + button.toString());
    return 0;
  }
};

class StockLauncher final : public QObject {
  Q_OBJECT
public:
  QString program, mode;

private:
  void exchange(const QString &command, const QByteArray &request,
                const QByteArray &role, QByteArray *reply = nullptr) {
    QProcess process;
    process.start(program, {"plugins", command});
    QVERIFY(process.waitForStarted(5000));
    QCOMPARE(process.write(request), request.size());
    process.closeWriteChannel();
    QVERIFY(process.waitForFinished(15000));
    QCOMPARE(process.exitStatus(), QProcess::NormalExit);
    const auto diagnostic = process.readAllStandardError();
    const auto output = process.readAllStandardOutput();
    if (!reply) {
      QVERIFY(process.exitCode() != 0);
      QVERIFY(output.isEmpty());
      return;
    }
    QVERIFY2(process.exitCode() == 0, diagnostic.constData());
    if (mode == "signed") {
      QVERIFY2(diagnostic.contains(role + " 2.0.0: independent SDK User worker, no additional grants"),
               diagnostic.constData());
    } else if (mode == "bundled") {
      QVERIFY2(diagnostic.contains("shared SDK User worker, no additional grants") &&
                   diagnostic.contains(role + ": core channel"), diagnostic.constData());
    } else {
      QVERIFY(!diagnostic.contains("SDK User worker"));
    }
    qInfo().noquote() << mode << role << diagnostic.trimmed();
    *reply = output;
  }

private slots:
  void policy() {
    using namespace StreamingQt::StreamSettings;
    const QString vrr = "1,8ms,9950,120,500,1";
    QVERIFY(validVrr(vrr));
    QVERIFY(!validVrr("1,8ms,9950,120,501,1"));
    const QJsonObject input{{"absolute", true}, {"grab", 2}, {"padMouse", false}};
    QVERIFY(validInput(input));
    QVERIFY(!validInput({{"grab", 3}}));
    QVERIFY(!validInput({{"absolute", 1}}));
    const QJsonObject video{{"width", 1920}, {"height", 1080}, {"fps", 90},
                            {"kbps", 20000}, {"input", input}};
    QVERIFY(validVideo(video));
    QVERIFY(!validVideo({{"height", 1080}}));
    QVERIFY(!validVideo({{"width", 4096}, {"height", 4096}}));
    QVERIFY(!validVideo({{"kbps", 20001}}));
    const QJsonObject patch{{"video", video}, {"vrr", vrr}, {"overlay", true}};
    const QJsonObject invalid{{"video", video}, {"endpoint", "other"}};
    QVERIFY(validPatch(patch));
    QVERIFY(!validPatch(invalid));
    const QJsonObject oldInput{{"absolute", false}, {"swapMouse", true}};
    const QJsonObject oldVideo{{"input", oldInput}, {"stats", true}};
    const auto profile = merged({{"video", oldVideo}, {"private", "kept"}}, patch);
    QCOMPARE(profile["private"].toString(), QString("kept"));
    const auto current = profile["video"].toObject();
    QVERIFY(current["stats"].toBool());
    QVERIFY(current["input"].toObject()["swapMouse"].toBool());
    QVERIFY(current["input"].toObject()["absolute"].toBool());
    QStringList args{"stream", "fixture", "7", "--mode=1280x720x60", "--bitrate=5000"};
    const auto previous = args;
    QVERIFY(!applyArgs(args, invalid));
    QCOMPARE(args, previous);
    QVERIFY(applyArgs(args, patch));
    QCOMPARE(args.mid(0, 3), previous.mid(0, 3));
    QVERIFY(!args.contains("--bitrate=5000") && !args.contains("--mode=1280x720x60"));
    for (auto field : {"--mode=1920x1080x90", "--bitrate=20000", "--desktop=1,0,0,2,0",
                       "--pad=0,1,0,0", "--vrr=1,8ms,9950,120,500,1", "--overlay"})
      QCOMPARE(args.count(field), 1);
    auto malformed = QStringList{"--desktop=1,0"};
    QVERIFY(!applyArgs(malformed, patch));
    QCOMPARE(malformed, QStringList{"--desktop=1,0"});
    qInfo().noquote() << "qt.policy validVrr validInput validVideo validPatch merged applyArgs"
                      << "invalid refused, original retained, derived" << args;
  }

  void protocol() {
    using namespace StreamingQt::SceneProtocol;
    const QJsonObject fields{{"mode", "fixture-1"}}, offer{{"channels", 2}};
    QStringList labels;
    QVERIFY(names(fields, labels, "test."));
    QCOMPARE(labels, QStringList{"test.mode = fixture-1"});
    QVERIFY(!names({{"mode", "bad/path"}}, labels, "test."));
    QVERIFY(!names({{"channels", "2"}}, labels, "test.", true));
    labels.clear();
    QVERIFY(invocation({{"values", fields}, {"announce", offer}, {"refresh_millihz", 73500}}, labels));
    QCOMPARE(labels.size(), 3);
    QVERIFY(labels.contains("launch.mode = fixture-1"));
    QVERIFY(labels.contains("announce.channels = 2"));
    QVERIFY(labels.contains("refresh_millihz = 73500"));
    QVERIFY(!invocation({{"refresh_millihz", 9999}}, labels));
    QVERIFY(!invocation({{"raw", "text"}}, labels));
    labels.clear();
    QJsonObject read{{"operation", "fixture.read"}, {"write", false}, {"path", fields},
                     {"query", QJsonObject{{"id", "9"}}}};
    QVERIFY(pairedRead(read, labels));
    QCOMPARE(labels.size(), 2);
    QVERIFY(labels.contains("path.mode = fixture-1") && labels.contains("query.id = 9"));
    read["write"] = true;
    QVERIFY(!pairedRead(read, labels));
    QVERIFY(!pairedRead({{"operation", "fixture.read"}, {"body", "raw"}}, labels));
    const QVariantMap source{{"status", 200}, {"etag", "v1"}, {"body", "6162"},
                             {"content_type", "text/plain"}, {"private", "redacted"}};
    auto expected = QJsonObject::fromVariantMap(source);
    expected.remove("private");
    QCOMPARE(publicReply(source), expected);
    QVERIFY(publicReply({{"status", 600}}).isEmpty());
    QVERIFY(publicReply({{"status", 200}, {"body", "0A"}}).isEmpty());
    QVERIFY(publicReply({{"status", 200}, {"body", "a"}}).isEmpty());
    qInfo().noquote() << "qt.protocol names invocation pairedRead publicReply"
                      << "launch and read labels retained, write refused, public body only" << expected;
  }

  void input() {
    using namespace StreamingQt::LauncherInput;
    QByteArray table;
    exchange("launcher-input", "launcher-input/1\n", "core.launcher-input", &table);
    QCOMPARE(table, QByteArray::fromHex("00010203040506070809"));
    QCOMPARE(table.size(), int(STREAMING_PAD_COUNT));
    exchange("launcher-input", "launcher-input/2\n", {});
    exchange("launcher-input", "launcher-ui/1\n", {});
    exchange("launcher-input", QByteArray(65, 'a'), {});
    PadRouter router;
    QVERIFY(router.setMapping(table));
    QVERIFY(!router.setMapping(table.left(9)));
    auto malformed = table;
    malformed[0] = 1;
    QVERIFY(!router.setMapping(malformed));
    malformed[0] = char(STREAMING_PAD_COUNT);
    QVERIFY(!router.setMapping(malformed));

    Receiver window;
    const struct { const char *name; StreamingPadFamily code; } families[] = {
        {"standard", STREAMING_PAD_STANDARD}, {"xbox", STREAMING_PAD_XBOX},
        {"playstation", STREAMING_PAD_PLAYSTATION}, {"nintendo", STREAMING_PAD_NINTENDO}};
    const struct { const char *name; StreamingPadButton code; } buttons[] = {
        {"south", STREAMING_PAD_SOUTH}, {"east", STREAMING_PAD_EAST}, {"west", STREAMING_PAD_WEST},
        {"north", STREAMING_PAD_NORTH}, {"up", STREAMING_PAD_UP}, {"down", STREAMING_PAD_DOWN},
        {"left", STREAMING_PAD_LEFT}, {"right", STREAMING_PAD_RIGHT},
        {"l", STREAMING_PAD_L}, {"r", STREAMING_PAD_R}};
    QStringList expected;
    for (auto family : families) {
      QCOMPARE(familyCode(family.name), uint32_t(family.code));
      for (auto button : buttons) {
        const QVector<Sample> down{{1, family.name, 1u << button.code}};
        router.update(&window, {{1, family.name, 0}}, true);
        router.update(&window, down, true);
        router.update(&window, down, true);
        router.update(&window, down, false);
        router.update(&window, down, true);
        expected << QString::fromLatin1(family.name) + "/" + button.name;
        QCOMPARE(window.events, expected);
      }
    }
    QCOMPARE(window.events.size(), 40);
    qInfo().noquote() << mode << "core.launcher-input launcher-input/1 40 fresh edges"
                      << "held across focus changes suppressed, invalid tables refused" << window.events;
  }

  void layout() {
    QByteArray table;
    exchange("launcher-layout", "launcher-ui/1\n", "core.launcher-ui", &table);
    QCOMPARE(table.size(), 40);
    exchange("launcher-layout", "launcher-ui/2\n", {});
    exchange("launcher-layout", "launcher-ui/1\nextra", {});
    exchange("launcher-layout", "launcher-input/1\n", {});
    const auto layout = requestLauncherLayout(program);
    const QVariantMap expected{
        {"sections", QVariantList{0,1,2}}, {"attached", QVariantList{1,2,0}},
        {"detached", QVariantList{0,2}}, {"categories", QVariantList{0,1,2,3,4,5,6,7,8}},
        {"modes", QVariantList{0,1,2,2,2,2,0,1,0,0,1,0,2,2,2,2,2,2}}};
    QCOMPARE(launcherLayout(table), expected);
    QCOMPARE(layout, expected);
    QVERIFY(launcherLayout(table.left(39)).isEmpty());
    for (int location : {0, 5, 8, 11, 13, 22, 39}) {
      auto malformed = table;
      malformed[location] = location < 22 ? table.at(location + 1) : char(3);
      QVERIFY(launcherLayout(malformed).isEmpty());
    }
    QWindow window;
    window.resize(160, 90);
    for (auto item : layout["modes"].toList()) {
      switch (item.toInt()) {
      case 0: window.showNormal(); QCOMPARE(window.visibility(), QWindow::Windowed); break;
      case 1: window.showMaximized(); QCOMPARE(window.visibility(), QWindow::Maximized); break;
      case 2: window.showFullScreen(); QCOMPARE(window.visibility(), QWindow::FullScreen); break;
      default: QFAIL("invalid window mode");
      }
    }
    qInfo().noquote() << mode << "core.launcher-ui launcher-ui/1 sections 0,1,2 attached 1,2,0"
                         " detached 0,2 categories 0..8 all 18 offscreen transitions, invalid tables refused";
  }
};

int main(int argc, char **argv) {
  qputenv("QT_QPA_PLATFORM", "offscreen");
  QGuiApplication app(argc, argv);
  const auto args = app.arguments();
  StockLauncher suite;
  suite.program = args.value(1);
  suite.mode = args.value(2, "bundled");
  if (args.size() > 3 || !QDir::isAbsolutePath(suite.program) ||
      !QStringList{"native", "bundled", "signed"}.contains(suite.mode) ||
      qgetenv("STREAMING_CORE_SANDBOX") != (suite.mode == "native" ? "off" : "on")) {
    qCritical("Use an absolute companion path, native | bundled | signed, and matching STREAMING_CORE_SANDBOX");
    return 2;
  }
  return QTest::qExec(&suite, 1, argv);
}

#include "stock_launcher.moc"
