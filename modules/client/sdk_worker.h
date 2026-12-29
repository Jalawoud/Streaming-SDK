#pragma once
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif
// A handle selects one role in an isolated SDK worker. Paths
// denote the original package library (UTF-16 on Windows, bytes on Linux).
int streaming_core_isolated(void);
void *streaming_sdk_start(const char *owner, const void *path);
int streaming_sdk_call(void *handle, const void *request, size_t request_len,
                void *reply, size_t reply_len);
#ifdef _WIN32
// Optional local work while waiting for a reply. The host callback runs
// synchronously on the caller, at most once, after a successful write.
int streaming_sdk_call_during(void *handle, const void *request, size_t request_len,
                       void *reply, size_t reply_len, void (*run)(void *), void *context);
int streaming_sdk_can_batch(void *planner, void *repair);
int streaming_sdk_plan_repair(void *planner, void *repair, const void *request,
                       size_t request_len, void *reply, size_t reply_len);
#endif
void streaming_sdk_stop(void *handle);
#ifdef __cplusplus
}
#endif
