#pragma once
#include "media.h"
#include "filter_locality.h"
#include <utility>
#ifdef _WIN32
#include <windows.h>
#else
#include <fcntl.h>
#include <sys/mman.h>
#include <unistd.h>
#endif

namespace external {
// The broker may grow one open layer through these six fixed sizes.
// Even retaining every earlier mapping yields less than one 64 MiB frame.
constexpr size_t layer_capacity = 32u << 20;
static_assert(layer_capacity * 2 <= LIMIT);
constexpr size_t layer_buffer_size(size_t canvas) {
  size_t bytes = 1u << 20;
  if (canvas < bytes) return 0;
  while (bytes < canvas && bytes < layer_capacity) bytes *= 2;
  return bytes;
}

// Dedicated fixed-length pixels per open role, never protocol metadata,
// decoder memory or another role's canvas. A filter gets read-only input.
// A layer gets a separate output area that only it writes.
struct PixelSurface {
  uint8_t *data = nullptr;
  size_t size = 0;
  PixelSurface() = default;
  PixelSurface(const PixelSurface &) = delete;
  PixelSurface &operator=(const PixelSurface &) = delete;
  ~PixelSurface() { clear(); }
  void swap(PixelSurface &other) noexcept {
    std::swap(data, other.data);
    std::swap(size, other.size);
  }
  bool map_layer(uintptr_t handle, size_t n) {
    if (n <= size || n != layer_buffer_size(n)) return false;
    PixelSurface next;
    if (!next.map(handle, n, true)) return false;
    swap(next);
    return true;
  }
  void clear() {
    if (!data) return;
#ifdef _WIN32
    UnmapViewOfFile(data);
#else
    munmap(data, size);
#endif
    data = nullptr;
    size = 0;
  }
  // A filter can write its argument. A private view faults in the input
  // pages on demand, copying only those the filter actually changes.
  bool map(uintptr_t handle, size_t n, bool writer, bool copy = false) {
    if (data || !n || n > LIMIT) return false;
#ifdef _WIN32
    data = static_cast<uint8_t *>(MapViewOfFile(reinterpret_cast<HANDLE>(handle),
                                copy ? FILE_MAP_COPY : writer ? FILE_MAP_WRITE : FILE_MAP_READ, 0, 0, n));
    if (!data) return false;
#else
    void *ptr = mmap(nullptr, n, writer ? PROT_READ | PROT_WRITE : PROT_READ,
                     copy ? MAP_PRIVATE : MAP_SHARED, int(handle), 0);
    if (ptr == MAP_FAILED) return false;
    data = static_cast<uint8_t *>(ptr);
#endif
    size = n;
    return true;
  }
};

// Called only by the trusted adapter. Returns 1 on acknowledgement,
// 0 for byte transport or -1 when a channel has failed.
int offer_pixels(Host &h, PixelSurface &surface, size_t bytes, FilterPair pair = {});
} // namespace external
