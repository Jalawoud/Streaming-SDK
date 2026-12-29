#pragma once
// Plugin management for an application that owns its own streaming loop.
// Link the streaming-client-plugins-c library. Strings use UTF-8. All functions are
// synchronous. Do not reenter the manager or a session from provider callbacks.
#include "media_provider.h"
#include "provider_extensions.h"
#include "draw_provider.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct StreamingPluginManager StreamingPluginManager;
typedef struct StreamingPluginSession StreamingPluginSession;
typedef struct StreamingPluginFaceMap StreamingPluginFaceMap;

// Choose a stable application ID and a semantic version. Supply existing
// absolute directories or NULL for desktop defaults. Use a trusted package
// directory for bundled_plugins. Native modules run with application privileges.
// No provider code runs during creation or metadata-only requests.
StreamingPluginManager *streaming_plugins_create(const char *id, const char *version,
                                    const char *private_data, const char *bundled_plugins);
void streaming_plugins_destroy(StreamingPluginManager *manager);

// Register a trusted implementation linked into the application as the
// incumbent for one native media contract. Use a regular binding JSON string
// (up to 64 KiB), with a distinct ID in the contract family, no library and
// no supports. Excludes host-provider and session-provider. For pacing,
// use streaming_plugins_register_pacing in plugin_pacing.h.
// Call on the idle manager before creating sessions. Returns 0 or -1. The
// binding is copied. The getter runs only at preflight or load. Its table,
// strings and code must remain valid through the last session close.
typedef const StreamingMediaV1 *(*StreamingMediaEntryV1)(void);
int32_t streaming_plugins_register_media(StreamingPluginManager *manager, const char *binding_json,
                                  StreamingMediaEntryV1 get);

// For desktop-input or audio-output tables with STREAMING_LOCAL_FEEDBACK_SOURCE,
// register the separate callback with the same lifetime as the getter.
int32_t streaming_plugins_register_media_with_feedback(StreamingPluginManager *manager, const char *binding_json,
                                                StreamingMediaEntryV1 get, StreamingPollLocalFeedbackV1 feedback);

// The same argv as "plugins manage" after the word "manage", e.g. {"state"}.
// Returns owned JSON or NULL. Free with streaming_plugins_free, never the C allocator.
// Preserve the response length and terminating NUL until it is freed.
// Installation and updates are explicit and may block. Keep off render threads.
char *streaming_plugins_request(StreamingPluginManager *manager, uint32_t argc, const char *const *argv);
// Manage an updatable native package. For "list", pass NULL for id.
// Uses the same JSON ownership and explicit update rules as requests.
char *streaming_plugins_module(StreamingPluginManager *manager, const char *action, const char *id);
// Explicit distributor check. Loads trusted native libraries and calls their
// ABI entry points without opening devices. Returns a JSON array of checked
// providers (id, contract, abi) or NULL. Release it with streaming_plugins_free.
char *streaming_plugins_check_media(StreamingPluginManager *manager);
void streaming_plugins_free(char *json);
// Description of the last error on this thread, valid until the next error.
const char *streaming_plugins_error(void);
// Machine-readable request failure, e.g. "stale_settings". Other failures
// use "failed". Same thread and lifetime as streaming_plugins_error().
const char *streaming_plugins_error_code(void);

// Snapshot the enabled signed controller/face-map/1 operation for a stream.
// No input provider is needed. Returns NULL on failure. A successful snapshot
// with no active map passes every button through. It may outlive the manager.
StreamingPluginFaceMap *streaming_plugins_face_map(StreamingPluginManager *manager);
// Apply to the Moonlight button mask after checking local shortcuts. Only the
// four face bits (0xf000) can change. A NULL snapshot leaves the mask unchanged
// and records an error. Finish all calls before freeing the snapshot.
uint32_t streaming_plugins_buttons(const StreamingPluginFaceMap *map, uint32_t buttons);
void streaming_plugins_face_map_free(StreamingPluginFaceMap *map);

// Count selected native providers without executing their entry points.
// Returns -1 on failure. Settings changes apply to the next open.
// Counts native media and pacing providers only. A signed luma operation
// can still be active when the native video-filter count is zero.
int32_t streaming_plugins_selected(StreamingPluginManager *manager, const char *contract);

// Open one native media contract. Pass the matching structure (e.g. the
// base of StreamingDrawOpenV1 for video-draw/1). Set size to its complete length.
// The manager supplies the validated settings, replacing info->settings.
// Use one owner thread for open, callbacks, reset and close. Keep any supplied
// device and window valid through close. A successful empty set is non-NULL.
// Sessions pin their own libraries and may outlive the manager.
StreamingPluginSession *streaming_plugins_open(StreamingPluginManager *manager, const char *contract,
                                  const StreamingOpenV1 *info);
// Use the same request as streaming_plugins_open. With a non-NULL owner, only
// the linked default receives this extended open request. Test base.size
// before casting. Keep owner alive and available on the session thread
// through close. A packaged decorator receives the context returned by the
// linked provider as usual. Only return an object intended for that use.
typedef struct {
    StreamingOpenV1 base;
    void *device;
    uint32_t detail;
    void *owner;
} StreamingOwnerOpenV1;

StreamingPluginSession *streaming_plugins_open_for(StreamingPluginManager *manager, const char *contract,
                                      const StreamingOpenV1 *info, void *owner);
void streaming_plugins_close(StreamingPluginSession *session);
void streaming_plugins_reset(StreamingPluginSession *session);

// Poll an enabled provider once after focused input or accepted audio.
// Returns 1 for a valid pulse (1..250 ms), 0 for none, -1 for API errors.
// The application selects the controller and decides whether to play it.
int32_t streaming_plugins_poll_local_feedback(StreamingPluginSession *session, uint32_t index,
                                       uint64_t now_us, StreamingLocalFeedbackV1 *out);

// Run the enabled signed luma operation and then the selected video-filter/1
// chain on a writable tightly packed frame. On error discard this frame.
// A failing wrapper with a fallback is disabled for subsequent frames.
// Returns 0 on success, including bypass, or -1 on failure.
int32_t streaming_plugins_filter(StreamingPluginSession *session, uint8_t *bytes, size_t length,
                          const StreamingFrameMeta *meta);

// Advanced integration for apps providing their own contract callbacks.
// Count is a stable upper bound including disabled instances. get returns NULL
// for an unavailable index. Borrowed tables and contexts live through close.
// Supply a writable context pointer. get sets it to NULL if unavailable.
// Call a provider only while enabled and only as its contract permits.
uint32_t streaming_plugins_count(const StreamingPluginSession *session);
const StreamingMediaV1 *streaming_plugins_get(const StreamingPluginSession *session, uint32_t index,
                                void **context);
// Index of the matching provider, starting with position 0. A negative result
// means there is no next provider. Wrappers invoke their own supported chain.
int32_t streaming_plugins_claim(const StreamingPluginSession *session, const char *claim, uint32_t position);
// Read the combined, validated plan before sampling the original video.
// Use streaming_plugins_claim(session, "picture.effect", 0) as the index.
// Set out->size to sizeof(*out). Returns 1 for an active plan, 0 if absent,
// disabled or querying a different index, -1 on a bad argument.
int32_t streaming_plugins_effect_plan(const StreamingPluginSession *session, uint32_t index,
                                     StreamingEffectPlanV1 *out);
// Offer allowed STREAMING_DECODE_* classes on an active policy-only decoder.
// Returns the nonempty selected subset, or -1 on refusal or invalid input.
int32_t streaming_plugins_decoder_plan(const StreamingPluginSession *session, uint32_t index,
                                      uint32_t offered);
// Disable a failing provider for this session. Returns 1 when claims are still
// covered, 0 for a claim without a fallback or -1 for an invalid index.
int32_t streaming_plugins_disable(StreamingPluginSession *session, uint32_t index);

#ifdef __cplusplus
}
#endif
