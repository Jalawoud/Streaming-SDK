// Linux, no GPU required. From the SDK root, compile with
// c++ -std=c++17 -pthread -Iclient/include runtime/native/tests/gl_allocator.cpp
#define GL_GLEXT_PROTOTYPES
#include "../external/draw_gl_allocator.h"
#include <atomic>
#include <cassert>
#include <sys/eventfd.h>

namespace {
using namespace external::drawing;
const auto render = std::this_thread::get_id();
std::atomic<int> opens{}, closes{}, allocations{};

struct Device {
  const std::thread::id creator = std::this_thread::get_id();
  uint8_t id{};
  bool open(const uint8_t *uuid) {
    assert(creator != render);
    ++opens;
    id = uuid[0];
    return id != 0;
  }
  bool allocate(Share &spec, DrawFd &dst) {
    assert(std::this_thread::get_id() == creator && spec.device[0] == id && dst.fd == -1);
    if (spec.width == 0) return false;
    dst.fd = eventfd(++allocations, EFD_CLOEXEC);
    return dst.fd != -1;
  }
  ~Device() {
    assert(std::this_thread::get_id() == creator);
    ++closes;
  }
};
using Allocator = GLAllocator<Device>;
}

int main() {
  int context, other;
  Share spec{};
  spec.device[0] = 1;
  spec.op = ShareTextures;
  spec.width = 3840;
  DrawFd in, out, empty, layer, resized;
  std::weak_ptr<Allocator> previous;
  {
    auto effect = Allocator::acquire(&context, spec.device);
    previous = effect;
    assert(effect->allocate(spec, in, out));
    auto overlay = Allocator::acquire(&context, spec.device);
    assert(effect == overlay);
    spec.op = ShareLayer;
    assert(overlay->allocate(spec, empty, layer));
    effect.reset();
    spec.width = 960;
    assert(overlay->allocate(spec, empty, resized));
    assert(empty.fd == -1 && opens == 1 && allocations == 4 && closes == 0);

    spec.device[0] = 2;
    assert(!overlay->allocate(spec, empty, empty));
    auto second = Allocator::acquire(&context, spec.device);
    assert(second != overlay && Allocator::acquire(&other, spec.device) != second);
    spec.width = 0;
    assert(!second->allocate(spec, empty, empty) && closes == 1);
    spec.width = 3840;
    DrawFd fresh;
    assert(second->allocate(spec, empty, fresh) && opens == 3);
    spec.device[0] = 0;
    auto unavailable = Allocator::acquire(&context, spec.device);
    assert(!unavailable->allocate(spec, empty, empty) && opens == 4);
  }
  assert(previous.expired() && opens == closes && allocations == 5);
  // All previously returned resources remain independent after teardown.
  uint64_t expected = 1;
  for (int fd : {in.fd, out.fd, layer.fd, resized.fd}) {
    eventfd_t value;
    assert(eventfd_read(fd, &value) == 0 && value == expected++);
  }
}
