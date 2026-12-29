// A separately built scene helper. Only local data and SDK headers are
// involved. No settings, companion executable or network calls are needed.
#include <qt/sceneprotocol.h>
#include <qt/streamsettings.h>
#include <QCoreApplication>
#include <QQmlExtensionPlugin>
#include <QtQml/qqml.h>

class PolicyCheck : public QObject {
  Q_OBJECT
public:
  Q_INVOKABLE QVariantMap review(int fps, const QString &choice) const {
    using namespace StreamingQt::StreamSettings;
    using namespace StreamingQt::SceneProtocol;
    const QString vrr = "1,4ms,9950,120,500,1";
    const QJsonObject input{{"swapPad", true}};
    const QJsonObject video{{"fps", fps}, {"input", input}};
    const QJsonObject patch{{"video", video}, {"vrr", vrr}};
    if (!validVrr(vrr) || !validInput(input) || !validVideo(video) || !validPatch(patch) ||
        validVrr("1,0ms,9950,120,500,1") || validInput({{"swapPad", "true"}}) ||
        validVideo({{"width", 1920}}) || validPatch({{"host", "other"}})) return {};
    const QJsonObject saved{{"video", QJsonObject{{"stats", true}}}};
    const auto combined = merged(saved, patch);
    QStringList args{"--mode=1280x720x60"};
    if (!applyArgs(args, combined) || applyArgs(args, {{"host", "other"}})) return {};

    const QJsonObject values{{"mode", choice}};
    QStringList labels;
    if (!names(values, labels, "choice.") ||
        !invocation({{"values", values}}, labels) ||
        !pairedRead({{"operation", "fixture.read"}, {"query", values}}, labels) ||
        pairedRead({{"operation", "fixture.read"}, {"write", true}}, labels) ||
        invocation({{"body", "text"}}, labels)) return {};
    const auto reply = publicReply({{"status", 200}, {"body", "6162"}, {"private", "omitted"}});
    if (reply.size() != 2 || reply["status"].toInt() != 200 ||
        !publicReply({{"status", 200}, {"body", "b"}}).isEmpty()) return {};
    const bool worker = QCoreApplication::arguments().contains("--isolated-scene");
    qInfo().noquote() << "PASS independent" << (worker ? "worker" : "linked")
                      << "qt.policy validVrr validInput validVideo validPatch merged applyArgs"
                         " qt.protocol names invocation pairedRead publicReply"
                      << args << labels << reply;
    return {{"args", args}, {"labels", labels}, {"reply", reply.toVariantMap()}};
  }
};

class SceneHelper final : public QQmlExtensionPlugin {
  Q_OBJECT
  Q_PLUGIN_METADATA(IID QQmlExtensionInterface_iid)
public:
  void registerTypes(const char *uri) override {
    qmlRegisterType<PolicyCheck>(uri, 1, 0, "PolicyCheck");
  }
};

#include "scene_helper.moc"
