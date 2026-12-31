#pragma once
// Trusted application-package modules only. C ABI, cdecl, host bitness. Every
// argument except the SDL window is borrowed for one synchronous call. Keep
// the table and its strings alive until unload. Never throw across this ABI.
#include <stddef.h>
#include <stdint.h>
#include "provider_settings.h"
#include "desktop_provider.h"
#include "frame_timing.h"
#include "pyro/packets.h"

#ifdef _WIN32
#define STREAMING_MEDIA_EXPORT __declspec(dllexport)
#else
#define STREAMING_MEDIA_EXPORT __attribute__((visibility("default")))
#endif

enum {
  STREAMING_MEDIA_ABI = 1,
  // Capabilities in the provider table.
  STREAMING_HARDWARE_DECODER = 1,
  STREAMING_DECODE_POLICY = 32768, // StreamingDecodePolicyV1, no codec or device callbacks
  STREAMING_WINDOW_OPENGL = 2,
  STREAMING_WINDOW_VULKAN = 4,
  STREAMING_CONTROLLER_BATTERY = 32,
  // Session flags in the open request.
  STREAMING_VIDEO_HDR = 1,
  STREAMING_VIDEO_VSYNC = 2,
  STREAMING_VIDEO_PACING = 4,
  // A private media worker is calling open. Informational only. This
  // grants no access and absence on an older SDK does not imply trust.
  STREAMING_OPEN_ISOLATED = 1u << 21,
  // video-render/1 only. Advertise in capabilities and check the matching
  // open flag before reading StreamingRenderFrameV1 from the submit argument.
  STREAMING_RENDER_DECODE_OUTPUT = 16,
  // video-render/1 only. Opt in to a windowless, host-sized CPU target.
  // Incompatible with WINDOW_OPENGL and WINDOW_VULKAN. Require the same
  // flag in open and a null window. Older hosts cannot lend this target.
  STREAMING_RENDER_RGBA = 65536,
  // Test info->format against these masks. Frames are tightly packed
  // Y, U, V planes, with ceil(width/2) x ceil(height/2) chroma unless 4:4:4.
  // 10-bit samples use the low bits of little-endian uint16_t words.
  STREAMING_FORMAT_TEN_BIT = 0xcaa00,
  STREAMING_FORMAT_444 = 0xacc04,
};

typedef struct {
  uint32_t size, flags;
  const StreamingSettingV1 *settings; // effective values, terminated by {NULL, NULL}
  uint32_t width, height, fps, format; // negotiated Moonlight VIDEO_FORMAT_*
  void *window; // legacy video-render only: borrowed SDL_Window* through close
  uint32_t channels, rate; // Stream channels and rate in Hz when supplied, zero otherwise
} StreamingOpenV1;

// When STREAMING_RENDER_DECODE_OUTPUT is active, submit's metadata points to base.
// Without either render flag only StreamingFrameMeta is available.
typedef struct {
  StreamingFrameMeta base;
  // Local microseconds on the decode_submit_us clock, sampled when this
  // picture became available to the host, before filters or presentation.
  // Zero means unknown. GPU readiness and display time are separate.
  uint64_t decoder_output_us;
} StreamingRenderFrameV1;

// STREAMING_RENDER_RGBA only. The submit metadata points to frame.base.
// Fill the borrowed RGBA8 image from top to bottom. It is cleared before
// each call, with stride = 4 * open.width, bytes = stride * open.height,
// at most 3840 * 2160 pixels. Do not keep the pointer. Use alpha 255 for
// opaque pixels. Return 0 to accept the image, 1 to skip without replacing
// the preceding image. A negative result fails the submission. The clock
// field is zero unless STREAMING_RENDER_DECODE_OUTPUT is also negotiated.
typedef struct {
  StreamingRenderFrameV1 frame;
  uint8_t *rgba;
  size_t bytes;
  uint32_t stride;
} StreamingRenderPixelsV1;

typedef struct {
  uint32_t buttons; // Moonlight button mask, plus the local request below when negotiated
  uint8_t lt, rt;
  int16_t lx, ly, rx, ry;
} StreamingPadV1;
typedef struct {
  StreamingPadV1 state;
  uint32_t family; // 0 unknown, 1 Xbox, 2 PlayStation, 3 Nintendo, 4 Steam
} StreamingControllerV1;

// Isolated controller-source/1 controllers() only. When open flags include
// STREAMING_OPEN_ISOLATED, player one can pulse this bit instead of emitting
// synthetic game buttons. The viewer strips it from all players and sends
// one "open" edge only to an approved navigation.menu hook of the same
// image while focused. Absent or revoked menus consume no game input.
enum { STREAMING_PAD_REQUEST_MENU = 1u << 30 };

typedef struct {
  uint32_t version, size;
  const char *id, *contract; // exact binding identity, both NUL-terminated
  uint32_t capabilities;
  // Called on the owner thread. Return NULL on failure. Every successful
  // open is paired with one close, including partial session startup.
  void *(*open)(const StreamingOpenV1 *);
  void (*close)(void *);
  void (*reset)(void *); // required for packet decoders, audio and desktop input

  // Implement only the selected contract. Leave unrelated callbacks NULL.
  // video-decode/1: send returns 0. Receive returns 1 complete planar frame or
  // 0 drained. Carry the matching unit's metadata through decode reordering.
  int32_t (*send)(void *, const uint8_t *, size_t, const StreamingFrameMeta *, uint32_t idr,
                  const StreamingPyroPacket *, size_t packet_count, uint32_t critical_packets);
  int32_t (*receive)(void *, uint8_t *, size_t, StreamingFrameMeta *);
  // video-render/1: 0 accepted or 1 skipped. Neither is a display timestamp.
  int32_t (*submit)(void *, const uint8_t *, size_t, const StreamingFrameMeta *, uint64_t id,
                    uint32_t overlay);
  // video-filter/1: in-place planar YUV, after any managed operation. Return 0.
  int32_t (*filter)(void *, uint8_t *, size_t, const StreamingFrameMeta *);
  // controller-source/1: number written (0..capacity), primary first.
  int32_t (*controllers)(void *, StreamingControllerV1 *, uint32_t capacity);
  // audio-output/1: interleaved signed 16-bit PCM. 0 queued, 1 dropped.
  int32_t (*audio)(void *, const int16_t *, uint32_t frames_per_channel);
  // desktop-input/1: reset clears the mapping state on loss of capture.
  int32_t (*desktop)(void *, const StreamingDesktopEventV1 *, StreamingDesktopReportV1 *, uint32_t capacity);
} StreamingMediaV1;

// Optional video-decode/1 policy. Bind with "decoderPlan":true, set
// base.size to sizeof(StreamingDecodePolicyV1) and base.capabilities to
// STREAMING_DECODE_POLICY alone. Supply open and close. Leave reset,
// send, receive and all unrelated callbacks NULL. No device, path, bitstream
// or decoded image is lent. Read the negotiated format and settings on open.
//
// The viewer calls choose at startup with only the classes allowed by the
// application and requested policy. Return a nonempty subset. Zero declines.
// Both classes allow hardware first and software recovery. A hardware offer
// expresses permission to attempt a device. Verify actual hardware output
// separately. The viewer selects and owns the backend and all resources.
enum { STREAMING_DECODE_SOFTWARE = 1, STREAMING_DECODE_HARDWARE = 2 };
typedef struct {
  StreamingMediaV1 base;
  uint32_t (*choose)(void *, uint32_t offered);
} StreamingDecodePolicyV1;

// Optional controller-source/1 tail. Set STREAMING_CONTROLLER_BATTERY and set
// base.size to sizeof(StreamingControllerMediaV1). After a nonempty controllers()
// poll, report the cached reading for its first pad on the same thread.
// Return 1 with both bytes, 0 when unavailable, or negative on error.
// State: 0 unknown, 1 absent, 2 discharging, 3 charging, 4 plugged in but
// not charging, 5 full. Percentage is 0..100 or 255 when unknown.
typedef struct {
  StreamingMediaV1 base;
  int32_t (*battery)(void *, uint8_t *state, uint8_t *percent);
} StreamingControllerMediaV1;

#ifdef __cplusplus
extern "C"
#endif
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void);

// Optional. One library can serve several contracts, for example the input and
// drawing halves of a zoom plugin that share a position. Export this instead of
// streaming_get_media_v1, returning the table for "video-draw/1" and so on, or NULL.
// Each contract keeps its own binding and ID. The extra bindings name the
// library's owner in "library". Contracts can run on different threads, so
// guard what they share.
typedef const StreamingMediaV1 *(*StreamingGetProviderV1)(const char *contract);
