#ifndef STREAMING_SDK_H
#define STREAMING_SDK_H
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {
#endif

typedef struct streaming_endpoint streaming_endpoint;
typedef struct streaming_bytes { const uint8_t *data; size_t len; } streaming_bytes;
typedef void (*streaming_write)(void *context, streaming_bytes value);
typedef int32_t (*streaming_invoke)(void *context, streaming_bytes method,
    streaming_bytes input, streaming_write write, void *writer);
typedef struct streaming_peer {
    uint32_t version;
    uint32_t size;
    void *context;
    streaming_invoke invoke;
    void (*retain)(void *context);
    void (*release)(void *context);
} streaming_peer;

enum { STREAMING_ABI_V1 = 1, STREAMING_OK = 0, STREAMING_INVALID = 1,
       STREAMING_FAILED = 2, STREAMING_UNSUPPORTED = 3, STREAMING_BUSY = 4,
       STREAMING_PANIC = 5 };
/* UTF-8 domain and method. Empty config selects {}. All spans are borrowed
 * only during the call. NULL data allowed iff len == 0. On failure the
 * writer receives UTF-8 diagnostics. On success call writes the result once.
 * A peer may be NULL. Otherwise all callbacks are mandatory, thread-safe
 * and must not unwind. invoke writes once synchronously before returning,
 * including on error. Context is retained for each live registration.
 * Operate and close only on the opening OS thread. A live handle used
 * on another thread returns INVALID without consuming it. Keep it alive
 * across the call. Never race a call with close. Reentry returns BUSY.
 * Close consumes on OK or PANIC. BUSY leaves the handle open.
 * An internal unwind disables further calls until close. A peer
 * returning PANIC as a handled error leaves the endpoint usable.
 * Never use a closed handle. Writers are required. Invalid handles, missing
 * writers and reentrant calls can fail without invoking the writer. */
uint32_t streaming_abi_version(void);
int32_t streaming_open_v1(streaming_bytes domain, streaming_bytes config,
    const streaming_peer *peer, streaming_endpoint **out, streaming_write write, void *writer);
int32_t streaming_call_v1(streaming_endpoint *endpoint, streaming_bytes method,
    streaming_bytes input, streaming_write write, void *writer);
int32_t streaming_close_v1(streaming_endpoint *endpoint);
#ifdef __cplusplus
}
#endif
#endif
