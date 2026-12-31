#pragma once
#include <QProcess>
#include "drawresources.h"
#include "launchermodule.h"
#include "permissionsettings.h"
#include <QRegularExpression>
#include <QSet>

inline constexpr auto coreSandboxKey = "launcher/v1/sandboxCorePlugins";
inline constexpr auto pluginGuestAdminKey = "launcher/v1/pluginGuestAdmin";

inline bool savedPluginGuestAdmin(const QSettings &settings) {
  return StreamingQt::permissionMatches(settings, pluginGuestAdminKey, true);
}

// Require an explicit opt-out. Missing, malformed and pre-worker settings
// must all keep the SDK's default User workers.
inline bool savedCoreSandbox(const QSettings &settings) {
#if defined(Q_OS_LINUX) || defined(Q_OS_WIN) || defined(Q_OS_MACOS)
  return !StreamingQt::permissionMatches(settings, coreSandboxKey, false);
#else
  Q_UNUSED(settings);
  // No loader backend means compiled controls only, even with a stale opt-out.
  return true;
#endif
}

inline bool coreWorkerIsolation = true;
inline bool coreSandboxActive() { return coreWorkerIsolation; }

// The selected scene's public binding is presentation metadata. Never
// forward a previous stream or an inherited launcher note to a new child.
inline QProcessEnvironment pluginWorkerEnvironment(bool stream, const QString &launcher) {
  auto env = QProcessEnvironment::systemEnvironment();
  env.remove("STREAMING_LAUNCHER_UI");
  env.remove("STREAMING_DRAW_RESOURCES");
  env.remove("STREAMING_DRAW_GPU");
  if (coreSandboxActive()) {
    env.remove("TSUKI_GAMEPAD_UI_STREAM");
    if (stream && StreamingQt::validLauncherUiId(launcher))
      env.insert("STREAMING_LAUNCHER_UI", launcher);
  }
  return env;
}

// Preserve the legacy one-entry spelling. No wildcard, repeated owner,
// mixed platform or partially parsed list is a valid device selection.
inline bool validDrawGpuAssignments(const QString &draw) {
  if (draw.isEmpty()) return true;
  if (draw.size() > 4096) return false;
  static const QRegularExpression id(R"(\Acore(?:\.[a-z][a-z0-9-]*)+\z)");
  QSet<QString> seen;
  for (const auto &grant : draw.split(',')) {
    const auto parts = grant.split('=');
    if (parts.size() != 2) return false;
    const auto binding = parts[0].split('@');
    const auto &owner = binding[0];
    if (binding.size() > 2 || !owner.startsWith("core.video-draw.") ||
        seen.contains(owner) || seen.size() >= 32 ||
        (binding.size() == 2 && owner == binding[1])) return false;
    for (const auto &name : binding)
      if (name.size() > 64 || !id.match(name).hasMatch()) return false;
    seen.insert(owner);
#if defined(Q_OS_WIN) || defined(Q_OS_MACOS)
    if (parts[1] != "hardware") return false;
#elif defined(Q_OS_LINUX)
    static const QRegularExpression pci(R"(\A[0-9a-fA-F]{4}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-9a-fA-F]\z)");
    if (!pci.match(parts[1]).hasMatch()) return false;
#else
    return false;
#endif
  }
  return true;
}

inline void configureDrawResources(QProcessEnvironment &env,
                                   const StreamingQt::PermissionSettings &permissions) {
  const auto draw = permissions.text("launcher/v1/drawGpu");
  if (!coreSandboxActive() || draw.isEmpty() || !validDrawGpuAssignments(draw)) return;
  env.insert("STREAMING_DRAW_GPU", draw);
  const auto resources = permissions.text(StreamingQt::DrawResources::key);
  if (StreamingQt::DrawResources::assigned(StreamingQt::DrawResources::owner(resources), draw))
    env.insert("STREAMING_DRAW_RESOURCES", resources);
}

inline bool localFilterWorkersReady = false;
#ifdef Q_OS_LINUX
#include "../../plugins/native/plugin_guest.h"

// Never pass the namespace to unrelated children (including URL handlers).
// The viewer passes it on only to a worker for a locally installed filter.
inline int pluginGuestFd = -1;
inline bool pluginGuestRequested = false;
inline void configurePluginWorker(QProcess &process, bool stream, const QString &launcher = {}) {
  auto env = pluginWorkerEnvironment(stream, launcher);
  env.remove("STREAMING_PLUGIN_USERNS_FD");
  env.remove("STREAMING_PLUGIN_GUEST_ADMIN");
  env.remove("STREAMING_PLUGIN_GPU");
  int fd = -1;
  if (stream && localFilterWorkersReady) {
    const StreamingQt::PermissionSettings permissions;
    const auto gpu = permissions.text("launcher/v1/pluginGpu");
    if (!gpu.isEmpty()) env.insert("STREAMING_PLUGIN_GPU", gpu);
    configureDrawResources(env, permissions);
    if (pluginGuestRequested) {
      fd = pluginGuestFd;
      env.insert("STREAMING_PLUGIN_GUEST_ADMIN", "on");
      env.insert("STREAMING_PLUGIN_USERNS_FD", QString::number(fd));
    }
  }
  process.setProcessEnvironment(env);
  process.setChildProcessModifier([fd] {
    if (fd >= 3 && fcntl(fd, F_SETFD, 0) < 0) _exit(1);
  });
}
#elif defined(Q_OS_WIN) || defined(Q_OS_MACOS)
inline void configurePluginWorker(QProcess &process, bool stream, const QString &launcher = {}) {
  auto env = pluginWorkerEnvironment(stream, launcher);
  if (stream && localFilterWorkersReady)
    configureDrawResources(env, StreamingQt::PermissionSettings{});
  process.setProcessEnvironment(env);
}
#endif

// Freeze the mode before starting Qt or any backend. The SDK confines each
// worker independently. Its Linux launcher needs Python and Bubblewrap.
inline bool initializePluginRuntime(bool smoke) {
  for (const char *key : {"STREAMING_PLUGIN_SANDBOX", "STREAMING_PLUGIN_GUEST_ADMIN",
                          "STREAMING_PLUGIN_USERNS_FD", "STREAMING_PLUGIN_GPU", "STREAMING_DRAW_GPU",
                          "STREAMING_DRAW_RESOURCES"})
    if (qEnvironmentVariableIsSet(key) && !qunsetenv(key)) return false;
  const StreamingQt::PermissionSettings settings;
  coreWorkerIsolation = savedCoreSandbox(settings);
  if (!qputenv("STREAMING_CORE_SANDBOX", coreSandboxActive() ? "on" : "off")) return false;
  if (!coreSandboxActive())
    qWarning("Core plugin isolation disabled in Diagnostics. Core plugins have full client access.");
#ifdef Q_OS_LINUX
  if (!smoke && savedPluginGuestAdmin(settings)) {
    pluginGuestRequested = true;
    pluginGuestFd = streaming_guest_namespace();
    if (pluginGuestFd < 0) qWarning("Cannot create a guest administrator namespace for local filters");
  }
#endif
#if defined(Q_OS_WIN) || defined(Q_OS_LINUX) || defined(Q_OS_MACOS)
  localFilterWorkersReady = !smoke;
#else
  Q_UNUSED(smoke);
#endif
  return true;
}
