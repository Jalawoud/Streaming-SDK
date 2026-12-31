#pragma once
#include "media.h"

namespace external::drawing {

// Fixed-width metadata. Only the fallback appends packed 4-byte pixels
// (RGBA8 on GL, native DXGI on D3D). Never serialize
// StreamingDrawFrameV1, StreamingImageV1, or any GL object names, even as placeholders.
enum : uint64_t { Layer = 1, Effect = 2, Viewport = 4, Redraw = 8, Plan = 16 };
enum : uint32_t { PaintLayer = 10, PaintEffect, GetViewport, GetRedraw, GetPlan, ShareTextures };
static_assert(sizeof(StreamingEffectPlanV1) == 16);
constexpr size_t MaxImages = 2 + 8; // picture, history, and STREAMING_MAX_SOURCES

// Host chooses both dedicated surfaces. Native handles travel separately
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

} // namespace external::drawing
