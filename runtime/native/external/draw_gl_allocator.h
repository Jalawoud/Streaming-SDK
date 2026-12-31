#pragma once
#include "draw_shared_gl.h"
#include <condition_variable>
#include <memory>
#include <mutex>
#include <optional>
#include <thread>

namespace external::drawing {

// Vulkan ICD teardown can change the calling thread's GL dispatch. Confine
// creation, allocation and teardown to a thread with no current GL context.
// Only the allocation device persists across callbacks. Every request needs
// new dedicated memory, even at the same size or for the same worker.
template<class Exporter> class GLAllocator {
  void *const context;
  uint8_t device[16];
  struct Request {
    Share &spec;
    DrawFd &input, &output;
    bool success = false;
  };
  std::mutex mutex;
  std::condition_variable changed;
  Request *pending = nullptr;
  bool stopping = false;
  std::thread thread;

  void run() {
    std::optional<Exporter> exporter;
    std::unique_lock lock(mutex);
    for (;;) {
      changed.wait(lock, [this] { return pending || stopping; });
      if (stopping) return;
      auto &r = *pending;
      r.success = (exporter || exporter.emplace().open(device)) &&
                  (r.spec.op == ShareLayer || exporter->allocate(r.spec, r.input)) &&
                  exporter->allocate(r.spec, r.output);
      if (!r.success) exporter.reset();
      pending = nullptr;
      changed.notify_all();
    }
  }

 public:
  GLAllocator(void *owner, const uint8_t (&uuid)[16]) : context(owner) {
    memcpy(device, uuid, sizeof(device));
    thread = std::thread([this] { run(); });
  }
  ~GLAllocator() {
    {
      std::lock_guard lock(mutex);
      stopping = true;
      changed.notify_all();
    }
    thread.join();
  }

  // Same render thread, same live context, same physical device. Dropping
  // the last presenter closes the device, even if SDL later reuses a handle.
  static std::shared_ptr<GLAllocator> acquire(void *owner, const uint8_t (&uuid)[16]) {
    static thread_local std::weak_ptr<GLAllocator> recent;
    auto current = recent.lock();
    if (!current || current->context != owner || memcmp(current->device, uuid, sizeof(uuid))) {
      current = std::make_shared<GLAllocator>(owner, uuid);
      recent = current;
    }
    return current;
  }

  bool allocate(Share &spec, DrawFd &input, DrawFd &output) {
    if (memcmp(spec.device, device, sizeof(device)) ||
        (spec.op != ShareLayer && spec.op != ShareTextures)) return false;
    Request request{spec, input, output};
    std::unique_lock lock(mutex);
    changed.wait(lock, [this] { return !pending; });
    pending = &request;
    changed.notify_all();
    changed.wait(lock, [&] { return pending != &request; });
    return request.success;
  }
};
} // namespace external::drawing
