#ifndef STREAMING_PRESENT_H
#define STREAMING_PRESENT_H
#include "streaming.h"
#ifdef __cplusplus
extern "C" {
#endif

/* Synchronous presentation of an application-owned frame. Both callbacks
 * and their contexts are borrowed on this thread for one call. A hook
 * receives a continuation and its opaque token. It may call next(token)
 * once before returning, inspect the downstream result and override it.
 * Further attempts return STREAMING_PRESENT_USED without another submission.
 * Never retain or share the token, or unwind through a callback.
 *
 * Keep the frame and any error object in the calling language. The hook
 * places the frame where downstream can access it before calling next.
 * Both callbacks and streaming_present_v1 return ACCEPTED, SKIPPED or any
 * negative error code. Positive values other than ACCEPTED are invalid. */
enum {
    STREAMING_PRESENT_ACCEPTED = 1,
    STREAMING_PRESENT_SKIPPED = 0,
    STREAMING_PRESENT_FAILED = -1,
    STREAMING_PRESENT_INVALID = -2,
    STREAMING_PRESENT_USED = -3,
    STREAMING_PRESENT_PANIC = -4
};
typedef int32_t (*streaming_present_next)(void *token);
typedef int32_t (*streaming_present_hook)(void *context,
    streaming_present_next next, void *token);
int32_t streaming_present_v1(streaming_present_hook hook, void *hook_context,
    streaming_present_next downstream, void *downstream_context);

#ifdef __cplusplus
}
#endif
#endif
