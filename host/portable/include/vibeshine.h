#ifndef VIBESHINE_PORTABLE_H
#define VIBESHINE_PORTABLE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif
#if defined(_WIN32)
#define VS_EXPORT __declspec(dllexport)
#else
#define VS_EXPORT __attribute__((visibility("default")))
#endif

/* v1 layouts are frozen. New incompatible layouts get a new entry symbol.
 * Native platform ABI, default packing, cdecl, UTF-8. This is a trusted,
 * in-process interface. Never load libraries from untrusted input.
 * Use naturally aligned, initialized inputs and disjoint writable outputs.
 * Pointers must remain valid for the call. A non-NULL pointer must cover
 * the declared size. C strings must be terminated. No exceptions across C. */
#define VS_ABI_VERSION 1
typedef int32_t vs_status;
#define VS_OK 0
#define VS_INVALID 1
#define VS_INCOMPATIBLE 2
#define VS_UNAVAILABLE 3
#define VS_UNSUPPORTED 4
#define VS_FAILED 5
#define VS_CONTRACT 6
#define VS_BUSY 7
#define VS_LIMIT 8
#define VS_DENIED 9

#define VS_PENDING 0
#define VS_FULFILLED 1
#define VS_FALLBACK 2
#define VS_DEGRADED 3
#define VS_FAILURE 4

/* Set action on EVERY dispatched operation. VS_OK requires FULFILLED,
 * FALLBACK or DEGRADED. Any other return requires FAILURE. Changed outcomes
 * require a nonempty, log-safe, single-line reason and effect. All char
 * arrays include a terminating NUL. FULFILLED has empty reason and effect
 * and no audit ID. Changed outcomes may carry a host audit receipt. Never
 * log raw payloads. The runtime initializes callback outcomes to pending. */
typedef struct vs_outcome {
    uint32_t action;
    uint32_t has_audit_id;
    uint64_t audit_id;
    char reason[256];
    char effect[256];
} vs_outcome;

#define VS_H264 1
#define VS_HEVC 2
#define VS_AV1 3
#define VS_PYROWAVE 4
#define VS_RESUMING 1
#define VS_HDR_REQUESTED 2
#define VS_AUDIO 4
#define VS_CONTROLLER 8
#define VS_HAPTICS_PCM 16
typedef struct vs_stream {
    uint64_t session_id;
    uint64_t generation;
    uint64_t bitrate_bps;
    uint32_t app_id;
    uint32_t width;
    uint32_t height;
    uint32_t fps;
    uint32_t codec; /* VS_H264 .. VS_PYROWAVE */
    uint32_t bit_depth; /* 8 or 10 */
    uint32_t chroma; /* 420 or 444 */
    uint32_t audio_duration_ms;
    uint32_t flags; /* VS_RESUMING | VS_HDR_REQUESTED | ... */
} vs_stream;

#define VS_PREPARING 1
#define VS_ACTIVATED 2
#define VS_CONNECTED 3
#define VS_PAUSED 4
#define VS_ABORTED 5
#define VS_ENDED 6
#define VS_APP_STARTING 7
#define VS_APP_RUNNING 8
#define VS_APP_LAUNCH_FAILED 9
#define VS_APP_STATUS_UNAVAILABLE 10
#define VS_APP_EXITED 11
#define VS_APP_UNSUCCESSFUL_EXIT 12
#define VS_APP_RETIRING 13

/* Optional recommendations. Only the host decides what to apply. */
#define VS_PREFER_ENCODER 1
#define VS_RUMBLE_PERCENT 2
#define VS_HAPTICS_PERCENT 4
#define VS_STICK_DEADZONE 8
#define VS_INVERT_LEFT_Y 16
#define VS_INVERT_RIGHT_Y 32
typedef struct vs_plan {
    uint32_t fields; /* bitset of present values, zero preserves defaults */
    uint32_t rumble_percent; /* 0..100 */
    uint32_t haptics_percent; /* 0..100 */
    uint32_t stick_deadzone; /* 0..32767 */
    uint32_t invert_left_y; /* 0 or 1 */
    uint32_t invert_right_y; /* 0 or 1 */
    char prefer_encoder[258]; /* backend or provider/backend */
} vs_plan;

/* Versioned application-defined methods. Use the same contract in both
 * directions. The recipient checks the interface, major, operation and
 * grants before dispatch. No ambient authority or automatic forwarding.
 * Borrowed, disjoint byte buffers, length <= VS_MAX_BYTES. Set *written
 * on every success (including zero). Output may be NULL for zero capacity.
 * Ignore all output bytes on failure. Requests and returned dispositions
 * are checked by the runtime in both directions. */
#define VS_MAX_BYTES 1048576
typedef struct vs_request {
    const char *interface_id; /* 1..128 ASCII letters, digits, '.', '_' or '-' */
    const char *operation;    /* same grammar */
    uint32_t major; /* nonzero */
    const uint8_t *data; /* may be NULL only when size == 0 */
    size_t size;
} vs_request;

typedef vs_status (*vs_invoke_fn)(void *context, const vs_request *request,
    uint8_t *output, size_t capacity, size_t *written, vs_outcome *outcome);
typedef struct vs_services {
    void *context;
    vs_invoke_fn invoke;
} vs_services;

/* All callbacks are synchronous. Never retain argument pointers or services
 * past the call, call services on other threads or reenter this host. services
 * may be NULL. Only context survives between calls. destroy is called once
 * on successful ownership transfer, including rejected dynamic instances. */
typedef vs_status (*vs_prepare_fn)(void *context, const vs_services *services,
    const vs_stream *stream, vs_plan *plan, vs_outcome *outcome);
typedef vs_status (*vs_event_fn)(void *context, const vs_services *services,
    const vs_stream *stream, uint32_t phase, vs_outcome *outcome);
typedef vs_status (*vs_destroy_fn)(void *context, vs_outcome *outcome);

/* Optional, synchronous read-only media observation. A plugin cannot keep,
 * close or modify a resource, enqueue work that outlives the callback or
 * veto delivery. The host must explicitly opt in before exposing any media.
 * No buffer transfer or serialization occurs in the runtime. */
#define VS_RAW_VIDEO 1
#define VS_CODED_VIDEO 2
#define VS_OPUS 3
#define VS_CPU 1
#define VS_DMABUF 2
#define VS_D3D11 3
#define VS_CV_PIXEL_BUFFER 4
#define VS_AHARDWAREBUFFER 5
#define VS_KEYFRAME 1
#define VS_AFTER_INVALIDATION 2
#define VS_RGBA8 1
#define VS_BGRA8 2
#define VS_RGB10A2 3
#define VS_BGR10A2 4
#define VS_RGBA16_FLOAT 5
#define VS_NV12 6
#define VS_P010 7
#define VS_I420 8
#define VS_I444 9
#define VS_I420P10 10
#define VS_I444P10 11
#define VS_MAX_PLANES 4

typedef struct vs_plane {
    const uint8_t *data; /* CPU only, points at the plane's first byte */
    size_t size;         /* readable byte length. Zero for native surfaces */
    uint64_t handle;     /* borrowed DMA-BUF fd or native handle. Zero for CPU */
    uint64_t offset;     /* DMA-BUF byte offset or D3D11 subresource, else zero */
    uint32_t stride;     /* bytes per row, CPU raw or DMA-BUF only */
    int32_t acquire_fence; /* DMA-BUF sync fd, -1 if absent. Ignored otherwise */
} vs_plane;

typedef struct vs_media {
    uint32_t kind;    /* VS_RAW_VIDEO, VS_CODED_VIDEO, VS_OPUS */
    uint32_t storage; /* VS_CPU for packets. Native handles for raw only */
    uint64_t sequence;
    uint64_t timestamp_ns; /* source clock, zero if unavailable */
    uint32_t width;  /* actual raw dimensions. Zero for packets */
    uint32_t height;
    uint32_t format; /* raw pixel enum (DRM fourcc for DMA-BUF), codec for coded video, zero for Opus */
    uint32_t flags;  /* coded video only, VS_KEYFRAME | VS_AFTER_INVALIDATION */
    uint64_t modifier; /* DRM modifier for DMA-BUF, otherwise zero */
    const vs_plane *planes; /* 1..4. One for packets or non-DMA native surfaces */
    size_t plane_count;
} vs_media;

/* CPU raw planes follow the format order (Y,UV or Y,U,V for planar
 * formats). Native surfaces must be ready for synchronous reads. For
 * DMA-BUF, honor plane modifiers and wait for any acquire fence first.
 * D3D11 uses a borrowed shared NT HANDLE, not an ID3D11Texture2D pointer.
 * CV_PIXEL_BUFFER uses CVPixelBufferRef. AHARDWAREBUFFER uses AHardwareBuffer*.
 * Native pointer values are widened from uintptr_t. Never release the handle.
 * The runtime validates layout, not OS handle validity or device access. */
typedef vs_status (*vs_observe_fn)(void *context, const vs_stream *stream,
    const vs_media *media, vs_outcome *outcome);

#define VS_CAP_PREPARE 1
#define VS_CAP_EVENT 2
#define VS_CAP_INVOKE 4
#define VS_CAP_OBSERVE 8

typedef struct vs_plugin {
    uint32_t abi_version;
    uint32_t struct_size;
    void *context;
    vs_prepare_fn prepare;
    vs_event_fn event;
    vs_invoke_fn invoke;
    vs_destroy_fn destroy;
    vs_observe_fn observe; /* optional tail. Prefix-only tables omit media */
} vs_plugin;

/* Dynamic plugins export the following symbol with C linkage:
 * VS_EXPORT vs_status vibeshine_plugin_v1(uint32_t abi, size_t size, vs_plugin *plugin);
 * Do not declare it on the host (Windows would try to export it). Static plugins can
 * use an arbitrary factory name. On failure the factory retains ownership
 * and rolls back. Check abi and size BEFORE writing the table. Session-only
 * providers may accept a prefix host supplying offsetof(vs_plugin, observe)
 * bytes. Set struct_size to the bytes written. Never write a partial field. */
typedef vs_status (*vs_entry_fn)(uint32_t abi, size_t size, vs_plugin *plugin);

/* A host handle owns one plugin. Use multiple handles for independent
 * providers. Serialize use with close. Callbacks must tolerate moving to
 * another thread between calls. No dispatch occurs during attachment.
 * Images remain resident for the lifetime of the process. Upgrade via a
 * fresh process. VS_UNSUPPORTED means the selected callback is absent or
 * declines the method. Only the host can refuse or end a stream.
 * vs_close requires exclusive ownership and consumes the host even when
 * cleanup fails. It permits NULL outcome when the diagnosis is discarded. */
typedef struct vs_host vs_host;
uint32_t vs_abi_version(void);
const char *vs_status_message(vs_status status);
vs_status vs_open(const char *absolute_path, vs_host **host);
/* Same as vs_open, with optional, independent cleanup diagnostics. On
 * factory success followed by a rejected table, rollback receives the
 * settled destroy outcome if present. Otherwise it stays VS_PENDING.
 * Never replace the original startup error with the cleanup warning. */
vs_status vs_open_with_rollback(const char *absolute_path, vs_host **host, vs_outcome *rollback);
/* For a trusted, linked factory. Uses the same table negotiation,
 * ownership and optional rollback reporting as vs_open_with_rollback. */
vs_status vs_create(vs_entry_fn factory, vs_host **host, vs_outcome *rollback);
vs_status vs_attach(const vs_plugin *plugin, vs_host **host); /* consumes context only on VS_OK */
vs_status vs_prepare(vs_host *host, const vs_services *services,
    const vs_stream *stream, vs_plan *plan, vs_outcome *outcome);
vs_status vs_event(vs_host *host, const vs_services *services,
    const vs_stream *stream, uint32_t phase, vs_outcome *outcome);
vs_status vs_invoke(vs_host *host, const vs_request *request, uint8_t *output,
    size_t capacity, size_t *written, vs_outcome *outcome);
/* Returns VS_CAP_* bits for installed callbacks, zero for a null handle.
 * Presence does not grant access or promise support for a particular method. */
uint32_t vs_capabilities(const vs_host *host);
vs_status vs_observe(vs_host *host, const vs_stream *stream, const vs_media *media,
    vs_outcome *outcome);
vs_status vs_close(vs_host *host, vs_outcome *outcome); /* consumes host even on cleanup failure */

#ifdef __cplusplus
}
#endif
#endif
