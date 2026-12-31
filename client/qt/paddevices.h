#pragma once

#include "launchermodule.h"
#include "padbackend.h"
#include <QLibrary>

namespace StreamingQt::LauncherInput {
class PadDevices {
public:
  PadDevices(const PadDevices &) = delete;
  PadDevices &operator=(const PadDevices &) = delete;

  explicit PadDevices(const QString &backend = {}) {
    const auto path = selectedLauncherModule(backend, QStringLiteral("client.launcher.input"));
    if (!path.isEmpty()) {
      library.setFileName(path);
      library.setLoadHints(QLibrary::ResolveAllSymbolsHint);
      auto entry = reinterpret_cast<StreamingLauncherInputEntry>(
          library.resolve("streaming_launcher_input_v1"));
      if (entry && start(entry())) return;
      qWarning("Launcher input module could not start, using bundled controls");
      library.unload();
    }
    start(Bundled::api());
  }
  ~PadDevices() { stop(); }

  // Borrowed only for the synchronous PadRouter::update call.
  StreamingPadAction action() const { return context ? api->action : defaultAction; }
  void suspend() {
    if (context) api->suspend(context, 0);
  }
  void releaseForPlayback() {
    if (context) api->suspend(context, 1);
  }

  // These operations are for a focused, native window only. The host passes
  // the same ordered and filtered samples that it uses for navigation.
  bool inspectorAvailable() const {
    return bundled() && bundled()->inspectorAvailable();
  }
  LocalShortcut localShortcut(const QVector<Sample> &visible) const {
    if (const auto *source = bundled())
      for (const auto &sample : visible)
        if (const auto key = source->shortcut(sample.id); key != LocalShortcut::Inactive)
          return key;
    return LocalShortcut::Inactive;
  }
  bool inspectorPressed(const QVector<Sample> &visible) const {
    return localShortcut(visible) == LocalShortcut::Controllers;
  }
  QVector<PadInfo> inspect(const QVector<Sample> &visible) const {
    QVector<PadInfo> result;
    if (const auto *source = bundled())
      for (const auto &sample : visible) {
        const auto info = source->info(sample.id);
        if (!info.attachment) return {};
        result.append(info);
      }
    return result;
  }
  bool identify(const PadInfo &requested, const QVector<Sample> &visible) {
    if (auto *source = bundled())
      for (const auto &sample : visible)
        if (sample.id == requested.id) return source->identify(requested);
    return false;
  }
  void stopIdentify() {
    if (auto *source = bundled()) source->stopIdentify();
  }

  QVector<Sample> samples() {
    Batch batch;
    if (context && api->poll(context, append, &batch) == 1 && batch.valid)
      return batch.samples;
    // Discard partial reports. The empty tick also clears the router's held
    // buttons so a fallback driver cannot manufacture a fresh button edge.
    if (context && api != Bundled::api()) {
      qWarning("Launcher input polling failed, using bundled controls");
      stop();
      library.unload();
      start(Bundled::api());
    }
    return {};
  }

private:
  Bundled::Source *bundled() const {
    return api == Bundled::api() ? static_cast<Bundled::Source *>(context) : nullptr;
  }
  struct Batch {
    QVector<Sample> samples;
    bool valid = true;
  };
  static void append(void *user, uint32_t id, uint32_t family, uint32_t buttons) {
    auto &batch = *static_cast<Batch *>(user);
    static const char *const names[] = {"standard", "xbox", "playstation", "nintendo"};
    if (family > STREAMING_PAD_NINTENDO || buttons >= bit(Count) ||
        batch.samples.size() >= 64) {
      batch.valid = false;
      return;
    }
    for (const auto &sample : std::as_const(batch.samples)) {
      if (sample.id == id) {
        batch.valid = false;
        return;
      }
    }
    batch.samples.append({id, names[family], buttons});
  }
  bool start(const StreamingLauncherInputV1 *table) {
    if (!table || table->version != 1 || table->size < sizeof(StreamingLauncherInputV1) ||
        !table->open || !table->poll || !table->suspend || !table->close || !table->action)
      return false;
    context = table->open();
    if (context) api = table;
    return context != nullptr;
  }
  void stop() {
    if (context) {
      api->suspend(context, 1);
      api->close(context);
      context = nullptr;
    }
  }

  QLibrary library;
  const StreamingLauncherInputV1 *api = nullptr;
  void *context = nullptr;
};
} // namespace StreamingQt::LauncherInput
