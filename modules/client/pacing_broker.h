#pragma once
#ifdef __cplusplus
extern "C" {
#endif
// The viewer has one active pacing stack. A Linux presentation tracker can
// borrow this same handle until the presenter finishes using the stack.
void *streaming_pacing_broker_load(const void *path);
void *streaming_pacing_broker_load_external(const void *path);
void *streaming_pacing_broker_symbol(void *handle, const char *name);
void streaming_pacing_broker_unload(void *handle);
#ifdef __cplusplus
}
#endif
