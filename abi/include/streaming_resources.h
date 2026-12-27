#ifndef STREAMING_SDK_RESOURCES_H
#define STREAMING_SDK_RESOURCES_H
#include "streaming.h"
#ifdef __cplusplus
extern "C" {
#endif

/* Optional extension to v1 for trusted native integrations. The embedding
 * application supplies a real, live resource of the documented kind. Never
 * reinterpret untrusted data as a pointer, API table, grant or owner. Names
 * and kinds are 1..128 ASCII letters, digits, '.', '-', '_' or '/'.
 *
 * The SDK copies the kind/name and retains the context once before installing
 * the slot. It releases once, on any thread, after the last use of that
 * registration, possibly after close. The owner is responsible for type,
 * alignment, bounds, thread safety, device synchronization and keeping the
 * resource and any necessary code alive for that entire interval. The
 * resource must satisfy the domain contract including any required object
 * or table layout. Address must be non-null. Length is in bytes, zero for
 * opaque handles. Kind "bytes" always denotes initialized, immutable,
 * readable storage, for both registrations and views. Both lifetime callbacks are required and must not unwind.
 * Native resource APIs are unsuitable for an untrusted caller.
 */
typedef struct streaming_resource {
    uint32_t version;
    uint32_t size;
    streaming_bytes kind;
    const void *address;
    size_t len;
    void *context;
    void (*retain)(void *context);
    void (*release)(void *context);
} streaming_resource;

typedef struct streaming_view {
    const void *address;
    size_t len;
} streaming_view;

/* Bind or replace a slot on the opening thread while the endpoint is idle.
 * NULL resource unbinds the name. Existing in-flight uses keep their own pin.
 * Failed validation leaves the old slot intact. A writer is mandatory and
 * receives the error diagnostic under the same rules as streaming_call_v1. */
int32_t streaming_bind_v1(streaming_endpoint *endpoint, streaming_bytes name,
    const streaming_resource *resource, streaming_write write, void *writer);

/* Only during a peer's invoke callback on the same thread, access a borrowed
 * view by name and exact kind. All reads and synchronization must finish
 * before returning. A domain may allow submitting commands to its own stream
 * during the callback when the SDK controls completion and pins all resources
 * until retirement. Never retain, transfer, close or rebind a borrowed handle.
 * Output is cleared on failure. No arbitrary lookup of other registrations. */
int32_t streaming_view_v1(streaming_bytes name, streaming_bytes kind, streaming_view *out);

/* Call a callback-scoped continuation or service, when explicitly granted.
 * Same thread only, valid through the dynamic extent of the peer invocation.
 * Individual contracts specify allowable methods, inputs and consumption.
 * Recursive dispatch on the same continuation is rejected. */
int32_t streaming_service_v1(streaming_bytes method, streaming_bytes input,
    streaming_write write, void *writer);
#ifdef __cplusplus
}
#endif
#endif
