#pragma once
// Optional exports for Linux local video-filter/1 libraries. Use C linkage
// and STREAMING_MEDIA_EXPORT from media_provider.h. No change to the required
// StreamingMediaV1 filter callback. The player chooses one path per session.
#include <stddef.h>
#include <stdint.h>

enum {
  STREAMING_SAMPLE_PQ_2020 = 1,    // otherwise SDR / BT.709
  STREAMING_SAMPLE_FULL_RANGE = 2, // otherwise video range
  STREAMING_OVERLAY_RECTS = 512,
  STREAMING_OVERLAY_PIXELS = 1048576,
};

// streaming_yuv_overlay_v1: original planar Y, Cb, Cr in the negotiated
// StreamingOpenV1 layout, before tone mapping. Tightly packed 8-bit or
// right-aligned little-endian 10-bit (not P010 or UNORM16). Chroma is W x H
// for 4:4:4 and ceil(W/2) x ceil(H/2) for 4:2:0. Flags describe this picture.
// Samples may be skipped. Do not retain pointers. No graphics handles.
//
// Return 0 and write a complete replacement layer: out[0] = count (0 clears),
// then count groups of six words: x, y, w, h, straight 0xAARRGGBB, ramp.
// Use positive sizes in source pixels, within the image. Respect both limits
// above, including overlaps, and 1 + count*6 <= words. Ramp 0 uses fixed
// alpha; otherwise use floor + 256*gain, both bytes. The viewer computes
// min(alpha, max(0, Y8-floor)*gain) where Y8 is the top eight luma bits.
// A nonzero result retires this worker, not the other layers.
typedef int (*StreamingYuvOverlayV1)(void *instance, const uint8_t *yuv,
    size_t bytes, uint32_t flags, uint32_t *out, size_t words);

// streaming_luma_overlay_v2: same result, W*H bytes of 8-bit luma only.
// streaming_luma_overlay_v1: same signature but returns x,y,w,h then w*h
// straight ARGB pixels, at most 512 x 128. Zero width or height clears it.
typedef int (*StreamingLumaOverlayV2)(void *instance, const uint8_t *y,
    size_t bytes, uint32_t *out, size_t words);
typedef StreamingLumaOverlayV2 StreamingLumaOverlayV1;

// Optional Linux export streaming_filter_data_v1 for local video-filter/1.
// Before a frame or sample, the broker may deliver a changed, nonempty
// <native-id>.data snapshot (at most 128 KiB). Bytes are borrowed for this
// call only. Return zero on acceptance. On rejection keep the last good state.
typedef int (*StreamingFilterDataV1)(void *instance, const uint8_t *bytes, size_t length);
