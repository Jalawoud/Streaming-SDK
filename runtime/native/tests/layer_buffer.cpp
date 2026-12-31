// Build at the SDK root with c++ -std=c++17 -Iclient/include.
// Two real views of a host-allocated, anonymous section. No plugin or GPU.
#include "../external/pixel_surface.h"
#include <cassert>
#include <cstdio>

namespace {
using external::PixelSurface;
using external::layer_buffer_size;
constexpr size_t MiB = 1u << 20;

struct Section {
#ifdef _WIN32
  HANDLE handle;
  explicit Section(size_t size) : handle(CreateFileMappingW(INVALID_HANDLE_VALUE, nullptr,
                                   PAGE_READWRITE, 0, DWORD(size), nullptr)) { assert(handle); }
  ~Section() { CloseHandle(handle); }
  uintptr_t id() const { return reinterpret_cast<uintptr_t>(handle); }
#else
  int handle;
  explicit Section(size_t size) : handle(memfd_create("test-layer", MFD_CLOEXEC)) {
    assert(handle >= 0);
    assert(!ftruncate(handle, off_t(size)));
  }
  ~Section() { close(handle); }
  uintptr_t id() const { return uintptr_t(handle); }
#endif
};
} // namespace

int main() {
  static_assert(layer_buffer_size(MiB - 1) == 0);
  static_assert(layer_buffer_size(MiB) == MiB);
  static_assert(layer_buffer_size(MiB + 1) == 2 * MiB);
  static_assert(layer_buffer_size(3840 * 2160 * 4) == 32 * MiB);
  static_assert(layer_buffer_size(64 * MiB) == 32 * MiB);

  Section initial(MiB), enlarged(32 * MiB);
  PixelSurface worker, viewer, next;
  assert(viewer.map(initial.id(), MiB, false));
  assert(worker.map_layer(initial.id(), MiB));
  worker.data[17] = 23;
  assert(viewer.data[17] == 23);

  // Both sides retain the old section when a new mapping fails.
  assert(!worker.map_layer(UINTPTR_MAX, 32 * MiB));
  assert(!worker.map_layer(enlarged.id(), 3 * MiB));
  assert(worker.size == MiB);
  worker.data[17] = 42;
  assert(viewer.data[17] == 42);

  assert(next.map(enlarged.id(), 32 * MiB, false));
  assert(worker.map_layer(enlarged.id(), 32 * MiB));
  viewer.swap(next);
  assert(!worker.map_layer(initial.id(), MiB));
  assert(!worker.map_layer(enlarged.id(), 32 * MiB));
  assert(worker.size == 32 * MiB);
  worker.data[17] = 61;
  worker.data[worker.size - 1] = 99;
  assert(viewer.data[17] == 61 && viewer.data[viewer.size - 1] == 99);
  assert(next.data[17] == 42);
  std::puts("Overlay section resize, failed replacement and retained pixels passed");
}
