#pragma once
#include "media.h"
#include <cmath>

namespace external::drawing {

// Private to one worker canvas. The mapped fallback and the imported
// texture have independent contents. A fresh layer that returned zero
// left its transparent target alone, even if it stays hidden for hours.
struct LayerContents {
  bool empty[2]{};
  bool clear(bool shared, bool replaced, bool fresh) const {
    return replaced || (fresh && !empty[shared]);
  }
  void painted(bool shared, bool fresh, int32_t result) {
    empty[shared] = fresh && result == 0;
  }
};

// Fixed-width metadata. Only the fallback appends packed 4-byte pixels
// (RGBA8 on GL, native DXGI on D3D). Never serialize
// StreamingDrawFrameV1, StreamingImageV1, or any GL object names, even as placeholders.
enum : uint64_t {
  Layer = 1,
  Effect = 2,
  Viewport = 4,
  Redraw = 8,
  Plan = 16,
  FilterTarget = 32,
  MetalTarget = 64
};
enum : uint32_t {
  PaintLayer = 10,
  PaintEffect,
  GetViewport,
  GetRedraw,
  GetPlan,
  ShareTextures,
  ShareLayer,
  ShareInput,
  PaintMetal
};
static_assert(sizeof(StreamingEffectPlanV1) == 16);
constexpr size_t MaxImages = 2 + 8; // picture, history, and STREAMING_MAX_SOURCES

// Host chooses a dedicated layer output or an effect input/output pair. Native handles travel separately
// on the same serialized channel. No descriptor ever comes from the worker.
struct Share {
  uint32_t instance, op, width, height, format, generation;
  uint64_t allocation;
  uint8_t device[16];
};
static_assert(sizeof(Share) == 48);

struct Frame {
  StreamingFrameMeta meta;
  StreamingViewportV1 picture;
  uint64_t id, target_us, now_us;
  uint32_t epoch, width, height, colour, fresh, count, format, generation;
};

struct Image {
  uint64_t id;
  uint32_t kind, width, height, colour;
  float content[4];
  uint32_t format;
  char name[68]; // provider ids are limited to 64 bytes
};

static_assert(sizeof(Frame) == 144 && sizeof(Image) == 112 && sizeof(StreamingLayerV1) == 24);

inline size_t pixels(uint32_t width, uint32_t height) {
  if (!width || !height || width > 8192 || height > 8192) return 0;
  const size_t bytes = size_t(width) * height * 4;
  return bytes <= LIMIT - sizeof(int32_t) - sizeof(StreamingLayerV1) ? bytes : 0;
}

// Pixel fallback uses the same top-left clip as the compositor. Retain
// one boundary texel for interpolation. No worker-supplied byte offset,
// pitch or region is ever used by a host graphics driver.
struct Region {
  uint32_t x, y, w, h;
  size_t bytes() const { return pixels(w, h); }
  bool inside(uint32_t width, uint32_t height) const {
    return w && h && x < width && y < height && w <= width - x && h <= height - y;
  }
};

inline Region clip(const StreamingLayerV1 &layer, uint32_t w, uint32_t h) {
  const float *a = layer.area;
  for (float v : layer.area) if (!std::isfinite(v)) return {};
  const float l = std::fmax(0.f, a[0]), t = std::fmax(0.f, a[1]);
  const float r = std::fmin(1.f, a[0] + a[2]), b = std::fmin(1.f, a[1] + a[3]);
  if (!(l < r && t < b)) return {};
  uint32_t x = uint32_t(std::floor(l * w)), y = uint32_t(std::floor(t * h));
  uint32_t right = uint32_t(std::ceil(r * w)), bottom = uint32_t(std::ceil(b * h));
  if (x) --x;
  if (y) --y;
  if (right < w) ++right;
  if (bottom < h) ++bottom;
  return {x, y, right - x, bottom - y};
}

inline Region updates(uint32_t w, uint32_t h, const StreamingLayerV1 *prior,
                      const StreamingLayerV1 &next, bool changed, bool fresh) {
  if (!prior) return changed ? Region{0, 0, w, h} : Region{};
  const auto area = clip(next, w, h);
  if (changed) return area;
  // A provider can reveal retained pixels by moving or enlarging the
  // clip without repainting. Pull any newly exposed pixels in that case.
  const auto old = clip(*prior, w, h);
  if (fresh || (area.x >= old.x && area.y >= old.y &&
      area.x + area.w <= old.x + old.w && area.y + area.h <= old.y + old.h)) return {};
  return area;
}

} // namespace external::drawing
