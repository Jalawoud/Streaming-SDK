#pragma once
#include "../frame_timing.h"
#include "renderer.h"
#include <SDL.h>

struct StreamingDisplay;
// Private viewer callback, not a provider ABI. Poll on slot retirement; the
// three plane descriptors (or null while polling) expire on return. Only the
// host composes tiles. Return true to request another limited-rate sample.
struct StreamingSamplePlane { const uint8_t *data; size_t bytes; };
struct StreamingSampler {
  void *owner;
  bool (*poll)(void *, const StreamingSamplePlane *, uint32_t flags,
               uint32_t *tiles, size_t capacity);
  int color;
};
// Same units and RGB order as common-c SS_HDR_METADATA.
struct StreamingHdr {
  uint16_t rgb[3][2], white[2];
  uint16_t peak, black, cll, fall, fullFrame;
};
extern "C" {
StreamingDisplay *streaming_display_open(SDL_Window *, int profile, int width, int height,
                           int hdr, int vsync, int smoothing,
                           uint32_t desaturate, const uint32_t *luma,
                           int timedImages = 0, int fps = 0);
// INPUT_DIRECT keeps original GPU planes. INPUT_FILTER shares the decoder
// device but stages the SDK's planar video-filter/1 format for CPU access.
// INPUT_DECODER consumes that same format from a video-decode/1 provider.
enum { STREAMING_INPUT_DIRECT, STREAMING_INPUT_FILTER, STREAMING_INPUT_DECODER };
StreamingDisplay *streaming_display_open_input(SDL_Window *, int profile, int width,
                                 int height, int hdr, int vsync, int smoothing,
                                 uint32_t desaturate, const uint32_t *luma,
                                 int timedImages, int fps, int input);
StreamingDisplay *streaming_display_open_sampled(SDL_Window *, int profile, int width,
                                 int height, int hdr, int vsync, int smoothing,
                                 uint32_t desaturate, const uint32_t *luma,
                                 int timedImages, int fps, int input,
                                 const StreamingSampler *sampler);
int streaming_display_readback(StreamingDisplay *, const uint8_t *, size_t,
                        const StreamingPyroPacket *, size_t, uint32_t,
                        uint8_t *planes, size_t capacity);
// Copy a complete tightly packed planar picture. No data outlives this call.
int streaming_display_upload(StreamingDisplay *, const uint8_t *planes, size_t length);
int streaming_display_can_overlap_decode(const StreamingDisplay *);
int streaming_display_decode(StreamingDisplay *, const uint8_t *, size_t,
                      const StreamingPyroPacket *, size_t, uint32_t);
void streaming_display_hud_scale(StreamingDisplay *, unsigned percent);
int streaming_display_draw(StreamingDisplay *, int pq, float fraction, const uint32_t *pixels,
                    int width, int height, int stride, uint64_t revision,
                    const uint8_t *graph, int count);
// The live viewer supplies timing for this decoded picture. The
// caller keeps ownership and the display copies only the timing fields.
int streaming_display_draw_frame(StreamingDisplay *, int pq, float fraction,
                          const uint32_t *pixels, int width, int height,
                          int stride, uint64_t revision, const uint8_t *graph,
                          int count, const StreamingFrameMeta *frame);
// DrawInputs is borrowed across precisely one synchronous draw or prediction.
// Pass nullptr immediately afterwards, before unloading failed providers.
void *streaming_display_draw_device(StreamingDisplay *);
void streaming_display_set_draw(StreamingDisplay *, void *inputs, uint64_t id, uint64_t now);
void streaming_display_finish_draw(StreamingDisplay *);
int streaming_display_redraw(StreamingDisplay *);
// Discard only the temporal prior on a stream reset or suspended surface.
void streaming_display_reset_motion(StreamingDisplay *);
// 1 requires one present, 0 skipped, negative on error.
int streaming_display_predict(StreamingDisplay *, float fraction);
// Same nonblocking acquire, projecting a full source interval ahead.
int streaming_display_replace(StreamingDisplay *);
int streaming_display_replace_step(StreamingDisplay *, unsigned step);
// Phase 1 is the latest original. Step orders consecutive predictions,
// while phase specifies the desired instant in units of the source pair.
int streaming_display_project(StreamingDisplay *, unsigned step, float phase);
int streaming_display_prepare_projection(StreamingDisplay *, float phase = 2.f);
int streaming_display_prepare_stall(StreamingDisplay *, unsigned step, float phase);
// Search the last decoded pair without shading or acquiring a presentation image.
int streaming_display_prepare_motion(StreamingDisplay *);
uint64_t streaming_display_motion_time(const StreamingDisplay *, uint64_t *finish);
uint64_t streaming_display_decode_ready(const StreamingDisplay *, uint64_t by);
uint64_t streaming_display_interpolation_time(const StreamingDisplay *);
// Number of swapchain images available for timed FIFO, or zero.
int streaming_display_timed_fifo(const StreamingDisplay *);
int streaming_display_start_worker(StreamingDisplay *, uint64_t (*clock)(), int playout);
int streaming_display_enqueue(StreamingDisplay *, uint64_t target, uint64_t (*gate)(void *), void *tracker);
int streaming_display_finish(StreamingDisplay *, uint64_t *stamp, uint64_t *target);
int streaming_display_timed(const StreamingDisplay *);
void streaming_display_tag_original(StreamingDisplay *, uint64_t id, uint64_t decodeCall);
uint64_t streaming_display_retired_ready(const StreamingDisplay *, uint64_t *id, uint64_t *real, uint64_t *projection);
void streaming_display_end_trace(StreamingDisplay *);
void streaming_display_trace(StreamingDisplay *, uint64_t (*clock)(), uint64_t serial);
int streaming_display_present(StreamingDisplay *, uint64_t leadUs = 0);
void streaming_display_hdr(StreamingDisplay *, const StreamingHdr *);
void streaming_display_extent(const StreamingDisplay *, uint32_t *width, uint32_t *height);
uint64_t streaming_display_gpu_time(StreamingDisplay *, uint64_t *draw);
// Elapsed GPU time from decode start through original draw completion.
uint64_t streaming_display_original_time(const StreamingDisplay *);
// Same retired slot. Zero when it had no projection or no timestamps.
uint64_t streaming_display_projection_time(const StreamingDisplay *);
// Retired real draw only. Zero return means there is no measured picture.
uint32_t streaming_display_changed_pixels(StreamingDisplay *, uint32_t *changed);
void streaming_display_close(StreamingDisplay *);
}
