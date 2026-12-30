#pragma once
#include "session_hooks.h"

// The base remains StreamingMediaV1. Advertise STREAMING_EXTENDED_ROLE for StreamingMapperV1
// or STREAMING_ROLE_V2 for the V2 tables below. Set size to the entire table.
// The two role versions are mutually exclusive.
enum { STREAMING_EXTENDED_ROLE = 64, STREAMING_ROLE_V2 = 256, STREAMING_LOCAL_FEEDBACK_SOURCE = 512,
       STREAMING_DATA_VIEW = 1024, STREAMING_AUDIO_METRICS = 2048 };

// Both rectangles use normalized x, y, width, height. The filter draws the
// crop and any layers in the existing filter call. Return their mapping here.
// After an accepted real picture, schedule may return ordered microsecond
// offsets strictly inside the offered interval, or zero to skip. Pair schedule
// with extra. The host may skip any slot. index refers to the original list.
// Offsets start at acceptance. A slot expires at the next offset or interval
// end. Each extra starts with the real picture's pixels. Return 1 to submit.
// Alternatively redraw may request a fresh filter pass on idle. All memory
// is borrowed for one call. Neither path owns the presentation clock.
typedef struct { float source[4], destination[4]; } StreamingViewportV1;
typedef struct {
    StreamingMediaV1 base;
    void (*viewport)(void*, StreamingViewportV1*);
    int32_t (*schedule)(void*, const StreamingFrameMeta*, uint32_t interval_us,
                        uint32_t *offsets_us, uint32_t capacity);
    int32_t (*extra)(void*, uint8_t*, size_t, const StreamingFrameMeta*, uint64_t now_us, uint32_t index);
    void (*submitted)(void*, uint32_t generated, uint32_t accepted);
    int32_t (*redraw)(void*, uint64_t now_us);
} StreamingVideoLayerV2;

enum { STREAMING_FOCUSED_POLL=10, STREAMING_SEND_TOUCH=6, STREAMING_SEND_PEN=7,
       STREAMING_SET_POINTER=8, STREAMING_LOCAL_ACTION=9, STREAMING_PAD_BUTTONS=10 };
enum { STREAMING_LOCAL_STATS=1, STREAMING_LOCAL_OVERLAY=2, STREAMING_LOCAL_DISCONNECT=3,
       STREAMING_LOCAL_FULLSCREEN=4, STREAMING_LOCAL_MINIMIZE=5, STREAMING_LOCAL_CAPTURE=6,
       STREAMING_LOCAL_MOUSE_MODE=7, STREAMING_LOCAL_CURSOR=8, STREAMING_LOCAL_REGION=9,
       STREAMING_LOCAL_KEYBOARD_GRAB=10,
       // Explicit, idempotent actions. Return one report on a focused
       // key press only, never in a poll, key release or mixed batch.
       STREAMING_LOCAL_SHOW_STATS=11, STREAMING_LOCAL_HIDE_STATS=12,
       STREAMING_LOCAL_WINDOWED=13, STREAMING_LOCAL_BORDERLESS=14 };
typedef struct {
    StreamingDesktopEventV1 base;
    float pressure;
    uint32_t contacts_supported;
    uint64_t now_us;
    StreamingViewportV1 viewport;
} StreamingFocusedEventV1;
typedef struct {
    StreamingDesktopReportV1 base; // x,y in logical window pixels for contacts
    uint32_t pointer_id;
    uint8_t phase, tool, buttons, tilt;
    float pressure, major, minor;
    uint16_t rotation;
} StreamingInputReportV1;
typedef struct {
    StreamingMediaV1 base;
    // Includes focused polls. Use STREAMING_DESKTOP_DEFAULT to delegate a real event.
    // For STREAMING_SET_POINTER, x selects absolute mode, y selects local visibility.
    // STREAMING_PAD_BUTTONS uses x as the current primary button mask. Zero
    // releases this mapper's contribution. Local actions use x as the ID.
    int32_t (*map)(void*, const StreamingFocusedEventV1*, StreamingInputReportV1*, uint32_t capacity);
} StreamingMapperV1;

typedef struct {
    StreamingMediaV1 base;
    // Use the supplied QPC or CLOCK_MONOTONIC domain. Return 1 if available.
    int32_t (*clock)(void*, uint64_t now_us, StreamingAudioClockV1*);
} StreamingAudioOutputV2;

// Shared by data, audio and device providers. Borrowed for one callback.
// encoding is an open-ended, NUL-terminated format name. Current producers
// use pcm_s16le, pcm_s16be or application/octet-stream. Inspect it first.
// frame_bytes is the interleaved stride. record_bytes / frame_bytes is the
// frame count. The transfer may split a record across callbacks. For
// unframed data stride, channels and rate may be zero.
// speaker_mask follows WAVEFORMATEXTENSIBLE, zero if unknown or inapplicable.
// Never infer layout from channel count, or duration from payload length alone.
typedef struct {
    uint32_t size;
    const char *encoding;
    uint32_t channels, rate;
    uint64_t speaker_mask;
    size_t frame_bytes;
    const uint8_t *data;
    size_t bytes;
    uint64_t record_bytes, offset; // logical length and this chunk's start
    uint32_t event;
    const uint8_t *descriptor; // optional borrowed UTF-8 JSON, no trailing NUL
    size_t descriptor_bytes;
} StreamingDataViewV1;
enum { STREAMING_DATA_CHUNK, STREAMING_DATA_BEGIN, STREAMING_DATA_END };

// data-output/1. Set only STREAMING_DATA_VIEW. The data-stream-v1 command sends
// BEGIN with the descriptor, then chunks and END on clean completion.
// Return 0 to accept. Any other value aborts this transfer. Always close.
typedef struct {
    StreamingMediaV1 base;
    int32_t (*submit)(void*, const StreamingDataViewV1*);
} StreamingDataOutputV1;

// audio-output/1. Set STREAMING_ROLE_V2 | STREAMING_DATA_VIEW. The standalone pipe
// requires zero for every event, including BEGIN and END. The decoder
// submits complete PCM records as CHUNK events without BEGIN or END.
typedef struct {
    StreamingAudioOutputV2 output; // clock optional here
    // Called instead of base.audio. Same queued/dropped/error convention.
    int32_t (*submit)(void*, const StreamingDataViewV1*);
} StreamingAudioOutputExV2;

// Optional audio-output/1 tail, independent of STREAMING_DATA_VIEW.
// Set STREAMING_ROLE_V2 | STREAMING_AUDIO_METRICS and the complete size.
// Without DATA_VIEW, keep output.submit null and implement output.output.clock.
// Return 1 for the latest measurement or 0 when unavailable. Sample the
// provider's own buffer without blocking. Sequence starts at 1 and advances
// per device request. All times are microseconds, each at most 10 seconds.
// Underruns and refused blocks are cumulative since open. No PCM, pointer,
// process ID or device handle is exposed to other providers.
typedef struct {
    uint32_t sequence, buffered_us, target_us, interval_us, request_us, underruns, refused;
} StreamingAudioMetricsV1;
typedef struct {
    StreamingAudioOutputExV2 output;
    int32_t (*metrics)(void*, StreamingAudioMetricsV1*);
} StreamingAudioOutputMetricsV2;

// Independent opt-in for desktop-input or audio-output, including base tables.
// Export streaming_poll_local_feedback_v1 with C linkage and the signature below. Set
// STREAMING_LOCAL_FEEDBACK_SOURCE. A focused input poll or accepted audio block
// offers one opportunity. Return 1 for a short pulse on the selected pad.
// The host may discard unfocused, expired or conflicting requests.
typedef struct { uint16_t low, high, duration_ms; } StreamingLocalFeedbackV1; // 1..250 ms
typedef int32_t (*StreamingPollLocalFeedbackV1)(void*, uint64_t now_us, StreamingLocalFeedbackV1*);

typedef struct {
    uint32_t device, buttons;
    uint16_t capabilities; // transport capabilities validated for this family
    uint8_t fingers, motion;
    float contact[2][3];   // x,y,pressure normalized
    float sensor[2][3];    // acceleration in m/s^2, gyro in deg/s
} StreamingPadDetailsV2;
enum { STREAMING_FEEDBACK_RESET, STREAMING_MOTORS, STREAMING_TRIGGERS, STREAMING_WAVEFORM, STREAMING_DEVICE_REPORT,
       STREAMING_LOCAL_MOTORS, STREAMING_MOTION_RATE };
typedef struct {
    uint32_t kind, sequence;
    uint16_t low, high, duration_ms, bytes;
    uint8_t data[960]; // interleaved little endian stereo s16 or native report
} StreamingFeedbackV1;
typedef struct { uint8_t fingers; float contact[2][3]; } StreamingSurfaceV1;
typedef struct {
    StreamingControllerMediaV1 controller;
    int32_t (*details)(void*, StreamingPadDetailsV2*);
    void (*feedback)(void*, const StreamingFeedbackV1*);
    int32_t (*surface)(void*, uint8_t index, StreamingSurfaceV1*); // additional primary surface
    // After controllers(), return 1 to route this additional array index,
    // 0 to omit. No callback means primary only. Keep indices stable.
    int32_t (*attached)(void*, uint8_t index);
    // Optional, independent telemetry for attached indices 1..15. Same
    // reading convention as controller.battery for index 0.
    int32_t (*battery_at)(void*, uint8_t index, uint8_t *state, uint8_t *percent);
    // Optional native arrival descriptor for a supported family/capability.
    // The adapter supplies the exact required length for the primary (index 0).
    // Return bytes written. Supply cached data, as this may run on each poll.
    int32_t (*attributes)(void*, uint8_t index, uint8_t *out, uint32_t capacity);
} StreamingPadSourceV2;

// STREAMING_DATA_VIEW with STREAMING_ROLE_V2. Scalar effects still go to source.feedback.
// STREAMING_WAVEFORM and STREAMING_DEVICE_REPORT go only to payload.
typedef struct {
    StreamingPadSourceV2 source;
    void (*payload)(void*, uint32_t kind, uint32_t sequence, const StreamingDataViewV1*);
} StreamingPadSourceExV2;

// Alternative controller-source/1 layout. Set only STREAMING_PAD_SNAPSHOT,
// set base.size to sizeof(StreamingPadSnapshotSourceV1), leave base.controllers
// NULL. The trusted application owns discovery, routing and all device handles.
// token is nonzero and unique to the current attachment in this activation.
// A hotplug replaces the token even if the same physical device returns.
// slot is the approved player index (0..15), not an SDL device index.
// Table inspection can occur on a different thread from activation. Open,
// map, feedback_at and close are serialized on the activation's own thread.
// Samples are latest-only. Do not retain borrowed arrays or infer elapsed
// time from call counts. Delayed decisions can be discarded.
enum { STREAMING_PAD_SNAPSHOT = 16384 };
enum {
    STREAMING_PAD_MOTORS = 2, STREAMING_PAD_TRIGGERS = 4, STREAMING_PAD_TOUCH = 8,
    STREAMING_PAD_ACCEL = 16, STREAMING_PAD_GYRO = 32, STREAMING_PAD_POWER = 64,
    STREAMING_PAD_SECOND_TOUCH = 256,
};
typedef struct {
    uint32_t token, buttons;
    int16_t lx, ly, rx, ry;
    uint8_t lt, rt, family, slot;
    uint16_t capabilities;
    uint8_t battery_state, battery_percent; // Only valid with STREAMING_PAD_POWER.
    uint8_t motion, fingers[2], reserved;   // Bit masks as in StreamingPadDetailsV2.
    float contact[2][2][3];                // Surface, finger, x/y/pressure.
    float sensor[2][3];                    // m/s^2 and deg/s, only when motion bit set.
} StreamingPadSnapshotV1;
// Optional controller-source/1 export: streaming_pad_telemetry_v1. The
// isolated worker calls it immediately before controllers() with only the
// trusted owner's currently approved, focused samples. The buttons, axes and
// triggers members stay zero: ordinary controls remain on the legacy SDL
// mirror. Gyro data is in degrees per second. The callback is synchronous;
// do not retain the borrowed array.
typedef void (*StreamingPadTelemetryV1)(void *, const StreamingPadSnapshotV1 *, uint32_t count);
typedef struct {
    StreamingMediaV1 base;
    // Write exactly count (0..16) mapped states in the supplied order. Return
    // 0 for success. The host retains local chords, focus and output routing.
    // Without explicit device telemetry approval all optional fields are zero.
    int32_t (*map)(void *, const StreamingPadSnapshotV1 *, StreamingPadV1 *, uint32_t count);
    // Optional veto on a specific host-proposed scalar effect. 1 accepts,
    // 0 suppresses. A stop/reset always takes effect. No raw HID commands.
    int32_t (*feedback_at)(void *, uint32_t token, uint8_t slot, const StreamingFeedbackV1 *);
} StreamingPadSnapshotSourceV1;
