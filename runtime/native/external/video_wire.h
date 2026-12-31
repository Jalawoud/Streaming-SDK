#pragma once
#include "draw_wire.h"
#include "filter_locality.h"
#include "repair_provider.h"

namespace external::video {
// Returns 1 when the exact frame was staged, 0 for ordinary IPC and -1
// for a broken exchange. Only unwrapped filter requests use this path.
int stage_filter(Host &host, const uint8_t *pixels, size_t size, FilterLocality &locality);

// All operations are relative to an inspected role, never selected by a peer.
// The base Filter response can be unchanged, checked spans or a full picture.
enum Operation : uint32_t {
  Send = 10, Receive, Present, GetViewport, Schedule, Extra, Submitted, Redraw,
  GetSource, Repair, ChooseDecoder
};
constexpr uint64_t bit(Operation op) { return uint64_t{1} << op; }
constexpr uint64_t layers = bit(GetViewport) | bit(Schedule) | bit(Extra) |
                            bit(Submitted) | bit(Redraw);
constexpr size_t max_unit = STREAMING_PYRO_MAX_PACKETS * 1024;
constexpr uint32_t max_slots = 64;
// The smallest complete YUV image has at least three bytes. Extra may
// accept unchanged pixels with a single byte or decline with zero bytes.
constexpr uint8_t duplicate = 1;
inline bool valid_offer(uint32_t classes) {
  return classes && !(classes & ~(STREAMING_DECODE_SOFTWARE | STREAMING_DECODE_HARDWARE));
}
static_assert(sizeof(StreamingFrameMeta) == 56 && sizeof(StreamingPyroPacket) == 8 &&
              sizeof(StreamingViewportV1) == 32);

inline bool handles(const std::string &name) {
  return name == "video-decode/1" || name == "video-filter/1" ||
         name == "video-render/1" || name == "video-source/1" ||
         name == "video-repair/1";
}
inline bool layer_mask(uint64_t callbacks, uint32_t caps) {
  return (callbacks & 1) && !(callbacks & ~(1 | layers)) &&
         ((!caps && callbacks == 1) || caps == STREAMING_ROLE_V2) &&
         bool(callbacks & bit(Schedule)) == bool(callbacks & bit(Extra)) &&
         (!(callbacks & bit(Schedule)) || !(callbacks & bit(Redraw)));
}
inline size_t frame_bytes(const StreamingOpenV1 &info) {
  const size_t w = info.width, h = info.height;
  if (!w || !h || w > 8192 || h > 8192 || w * h > 3840 * 2160) return 0;
  const size_t samples = (info.format & STREAMING_FORMAT_444)
      ? 3 * w * h : w * h + 2 * ((w + 1) / 2) * ((h + 1) / 2);
  return samples * (1 + !!(info.format & STREAMING_FORMAT_TEN_BIT));
}
inline bool source_format(uint32_t format) {
  return format == STREAMING_SOURCE_RGBA8 || format == STREAMING_SOURCE_BGRA8;
}
inline bool packet_map(const StreamingPyroPacket *p, size_t count, uint32_t critical, size_t bytes) {
  if (!bytes || bytes > max_unit || count > STREAMING_PYRO_MAX_PACKETS ||
      critical > count || (count && !p)) return false;
  if (!count) return true;
  for (size_t i = 0; i < count; ++i) {
    if (!p[i].size || p[i].size > bytes || p[i].flags > STREAMING_PYRO_RECORD_START ||
        (p[i].flags == STREAMING_PYRO_LOST && (!i || i < critical))) return false;
    bytes -= p[i].size;
  }
  return bytes == 0;
}

bool table(StreamingMediaV1 *api, uint64_t callbacks);
bool open(Host &h, const StreamingOpenV1 &info);
void reset(Host &h);
void close(Host &h);
uint64_t callbacks(const StreamingMediaV1 *api);
bool open(Worker &w, StreamingDrawOpenV1 &info);
void close(Worker &w);
bool reset(Worker &w);
bool run(Worker &w, uint32_t op, Reader &in, Bytes &out);
} // namespace external::video
