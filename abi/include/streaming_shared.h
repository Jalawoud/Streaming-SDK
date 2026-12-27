#ifndef STREAMING_SHARED_H
#define STREAMING_SHARED_H
#include "streaming.h"
#ifdef __cplusplus
extern "C" {
#endif

/* A shared service is an opaque capability. Obtain it only from a trusted
 * idle endpoint on its opening thread, using a documented export name.
 * It preserves identity and state and may outlive its source endpoint.
 * A live reference can be used concurrently for opens on other threads.
 * Keep the reference alive during each open, then release it exactly once
 * on any thread. Do not serialize it or give it to an untrusted party. */
typedef struct streaming_shared streaming_shared;
int32_t streaming_share_v1(streaming_endpoint *source, streaming_bytes name,
    streaming_shared **out, streaming_write write, void *writer);
/* Like streaming_open_v1, with optional services. Supply an array of count
 * non-null handles. Supply up to 64 ordinary services and at most 65 handles
 * total including callback runtime tokens. A binding may append one private
 * runtime token for shutdown. Only a runtime token can occupy slot 66.
 * One of each type unless the domain documents a collection. Services are
 * available only to domains that understand them. Only the selected services
 * are retained. No implicit transfer of a peer or permissions.
 *
 * A bridge exports "runtime" tokens to gate native-to-language callbacks.
 * Each token must be distinct. The source bridge or a bridge opened with
 * its separate "runtime_control" grant can call "runtime.retire" with no
 * payload. Close native resources first. Retirement returns BUSY with live
 * resource pins or from the runtime's own callback. On success it has
 * drained active calls and released each gated peer exactly once. No
 * further callbacks into those registrations are possible. Use only for
 * final language shutdown, after closing application endpoints and keeping
 * callback data valid through the retire call. */
int32_t streaming_open_shared_v1(streaming_bytes domain, streaming_bytes config,
    const streaming_peer *peer, const streaming_shared *const *services, size_t count,
    streaming_endpoint **out, streaming_write write, void *writer);
void streaming_release_shared_v1(streaming_shared *service);
#ifdef __cplusplus
}
#endif
#endif
