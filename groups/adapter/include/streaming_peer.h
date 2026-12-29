#ifndef STREAMING_PEER_H
#define STREAMING_PEER_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#if defined(_WIN32)
#define STREAMING_PEER_EXPORT __declspec(dllexport)
#else
#define STREAMING_PEER_EXPORT __attribute__((visibility("default")))
#endif

/* One native library per worker by default. Only a single, explicitly
 * approved trust unit may share a process. All pointers are worker-local.
 * C linkage, cdecl, natural layout, UTF-8 names, byte lengths without NUL.
 * All inputs and disjoint writable outputs must live through the call.
 * Never retain arguments, call from another thread or unwind across C. */
#define STREAMING_PEER_ABI 1
#define STREAMING_PEER_MAX_PAYLOAD 65536
#define STREAMING_PEER_MAX_EVENT 8192
#define STREAMING_PEER_MAX_VALUE 1048576

typedef int32_t StreamingPeerStatus;
#define STREAMING_PEER_OK 0
#define STREAMING_PEER_EMPTY 1
#define STREAMING_PEER_DENIED 2
#define STREAMING_PEER_MISSING 3
#define STREAMING_PEER_INCOMPATIBLE 4
#define STREAMING_PEER_UNKNOWN 5
#define STREAMING_PEER_INVALID 6
#define STREAMING_PEER_LIMIT 7
#define STREAMING_PEER_BUSY 8
#define STREAMING_PEER_UNAVAILABLE 9
#define STREAMING_PEER_FAILED 10

typedef struct StreamingPeerBytes {
    const uint8_t *data;
    size_t size;
} StreamingPeerBytes;

typedef struct StreamingPeerBuffer {
    uint8_t *data;
    size_t capacity;
    size_t size; /* written by the callee on success */
} StreamingPeerBuffer;

typedef struct StreamingPeerMethod {
    StreamingPeerBytes id;
    StreamingPeerBytes operation;
    uint16_t major;
    uint16_t min_minor;
} StreamingPeerMethod;

/* Every invocation settles its decision. On success return FULFILLED or
 * explain a FALLBACK or DEGRADED result. On error explain FAILURE. Changed
 * results carry nonempty log-safe, single-line reason and effect strings
 * including a final NUL. Never include paths, payloads, or private data.
 * Only pass through an audit receipt assigned by the trusted application. */
#define STREAMING_PEER_FULFILLED 1
#define STREAMING_PEER_FALLBACK 2
#define STREAMING_PEER_DEGRADED 3
#define STREAMING_PEER_FAILURE 4

typedef struct StreamingPeerOutcome {
    uint32_t action;
    uint32_t has_audit_id;
    uint64_t audit_id;
    char reason[192];
    char effect[192];
} StreamingPeerOutcome;

#define STREAMING_PEER_LATEST 0
#define STREAMING_PEER_NEXT 1

/* Available only on the active invocation thread. Synchronous, for bounded
 * control-plane work. Avoid calls from media, input, render and pacing
 * threads. Re-check optional capabilities on each use. A failed call may
 * already have had effects. Never automatically retry an invocation.
 *
 * JSON requests and replies use the existing SDK interface wire format.
 * resolve checks one method and returns the negotiated provider minor.
 * invoke optionally returns the provider's full SDK Decision as JSON,
 * including any failure explanation and audit receipt. Set its buffer
 * size to zero before calling. Leave it NULL to ignore the decision.
 * read_event takes a session-local sequence cursor for NEXT, or ignores
 * the incoming cursor for LATEST. EMPTY leaves the cursor unchanged.
 * The output publisher is optional. File slots and state use raw bytes,
 * and remain separately granted. File names always refer to host aliases. */
typedef struct StreamingPeerHostV1 {
    uint32_t abi_version;
    uint32_t struct_size;
    StreamingPeerStatus (*resolve)(StreamingPeerMethod method, uint16_t *minor);
    StreamingPeerStatus (*invoke)(StreamingPeerMethod method, StreamingPeerBytes json,
                                  StreamingPeerBuffer *reply, StreamingPeerBuffer *decision_json);
    StreamingPeerStatus (*publish)(StreamingPeerBytes topic, StreamingPeerBytes json,
                                   uint64_t *sequence);
    StreamingPeerStatus (*read_event)(StreamingPeerBytes topic, uint32_t mode,
                                      uint64_t *cursor, uint64_t *missed,
                                      StreamingPeerBuffer *json, StreamingPeerBuffer *publisher);
    StreamingPeerStatus (*read_file)(StreamingPeerBytes alias, StreamingPeerBuffer *bytes);
    StreamingPeerStatus (*state_get)(StreamingPeerBytes key, StreamingPeerBuffer *bytes);
    StreamingPeerStatus (*state_put)(StreamingPeerBytes key, StreamingPeerBytes bytes);
} StreamingPeerHostV1;

/* A descriptor is an SDK Descriptor JSON object in static storage, for
 * example {"id":"example.scale","major":1,"minor":0,"operations":["scale"]}.
 * Each library owns one API ID. This declaration grants no authority.
 * open and close may both be NULL for stateless code. A successful open
 * transfers exactly one instance. On failure open owns its rollback.
 * invoke receives a writable, initially empty 64 KiB reply buffer. Keep its
 * pointer and capacity intact, write one JSON value and set size.
 * close is called once on orderly retirement. A killed process may not
 * receive it. Never rely on a final callback for external cleanup. */
typedef struct StreamingPeerV1 {
    uint32_t abi_version;
    uint32_t struct_size;
    StreamingPeerBytes descriptor;
    StreamingPeerStatus (*open)(void **instance);
    StreamingPeerStatus (*invoke)(void *instance, const StreamingPeerHostV1 *host,
                                  StreamingPeerBytes operation, StreamingPeerBytes json,
                                  StreamingPeerBuffer *reply, StreamingPeerOutcome *decision);
    void (*close)(void *instance);
} StreamingPeerV1;

/* Export with C linkage. Check version and available size before writing.
 * Query is side-effect free. Return only a table of functions and metadata.
 */
STREAMING_PEER_EXPORT StreamingPeerStatus streaming_peer_query_v1(
    uint32_t version, size_t size, StreamingPeerV1 *table);
typedef StreamingPeerStatus (*StreamingPeerQueryV1)(uint32_t, size_t, StreamingPeerV1 *);

#ifdef __cplusplus
}
#endif
#endif
