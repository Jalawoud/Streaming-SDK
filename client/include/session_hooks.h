#pragma once
#include "media_provider.h"

// session-hooks/1. Open, all callbacks and close on one private worker.
// Pointers expire on return. Callback times use the local monotonic frame clock
// in microseconds unless the member names a different clock. Zero is unknown.
enum {
    STREAMING_BLOCK_ABANDONED, STREAMING_BLOCK_COMPLETE, STREAMING_BLOCK_RECOVERED, STREAMING_BLOCK_PARTIAL
};
typedef struct {
    uint32_t frame, index, blocks, data, parity, received_data, received_parity, outcome;
} StreamingBlockV1;
typedef struct {
    uint32_t frame, rtp, bytes, idr, rtt_ms, variance_ms;
    uint64_t first_us, assembled_us;
} StreamingArrivalV1;
typedef struct {
    uint32_t frame, rtp;
    uint64_t submitted_us, output_us;
} StreamingDecodedV1;
typedef struct {
    uint64_t position, time_us;
    uint32_t rate, discontinuity;
} StreamingAudioClockV1;
// Match by id. Only SUBMISSION carries frame and RTP. DISPLAY is a
// measured display time, REFRESH is a reference plus OS refresh counts.
enum { STREAMING_SUBMISSION, STREAMING_DISPLAY, STREAMING_REFRESH, STREAMING_PRESENT_CALL, STREAMING_DISJOINT };
typedef struct {
    uint64_t id, time_us, observed_us;
    uint32_t kind, frame, rtp, accepted, present_refresh, sync_refresh;
} StreamingPresentationV1;
// VIEWER uses the local viewer/1 proposal and result JSON on the hook thread.
// Never sent to a host or network route. See runtime/viewer.md.
// PEER is only valid for a dedicated controlPeer binding. Set message = 0.
// Propose one UTF-8 JSON value up to 8192 bytes for the approved method.
// The method and peer are fixed in the reviewed deployment. An accepted
// result contains one JSON value. No ordinary session callbacks are lent.
enum { STREAMING_HOOK_IDLE, STREAMING_HOOK_MESSAGE, STREAMING_HOOK_REQUEST,
       STREAMING_HOOK_VIEWER, STREAMING_HOOK_PEER };
typedef struct {
    uint32_t tag;      // provider correlation, echoed to result
    uint32_t message;  // negotiated type | (variant << 16) for MESSAGE
    uint32_t length;   // bytes written to supplied buffer
} StreamingProposalV1;
typedef struct {
    StreamingMediaV1 base;
    // JSON context includes admitted message types and selected fields.
    void (*connected)(void*, const uint8_t*, size_t);
    void (*block)(void*, const StreamingBlockV1*);
    // Bytes only for explicitly enabled unit observation. Otherwise NULL.
    void (*arrival)(void*, const StreamingArrivalV1*, const uint8_t*);
    void (*decoded)(void*, const StreamingDecodedV1*);
    void (*presentation)(void*, const StreamingPresentationV1*);
    void (*clock)(void*, const StreamingAudioClockV1*);
    void (*message)(void*, uint32_t, const uint8_t*, size_t);
    // A scheduled poll may return one STREAMING_HOOK_* proposal. REQUEST is route
    // JSON. MESSAGE is binary. A result is local acceptance or an HTTP reply.
    int32_t (*poll)(void*, uint64_t now_us, StreamingProposalV1*, uint8_t*, uint32_t capacity);
    void (*result)(void*, uint32_t tag, int32_t accepted, const uint8_t*, size_t);
    void (*gap)(void*, uint64_t dropped);
} StreamingSessionHooksV1;

// Optional tails. Set this bit and base.size to the complete table size.
enum { STREAMING_EXTENDED_FACTS = 128 };
typedef struct {
    uint64_t blocks, data, parity, received_data, received_parity;
} StreamingBlockTotalsV1;
typedef struct {
    StreamingBlockTotalsV1 outcomes[4]; // indexed by STREAMING_BLOCK_*, before sample drops
    uint64_t wire_bytes, datagrams, invalid, late, reordered, duplicates;
    uint64_t idr_requests, rfi_requests, assembled, decoded, decode_us;
    uint64_t queue_depth, queue_drops, skipped, decode_errors;
    uint64_t frames_complete, frames_recovered, frames_lost;
} StreamingCountersV1;
typedef struct {
    StreamingSessionHooksV1 hooks;
    // With check_prepare, inspect the operation reply JSON before launch.
    // 1 accepts, 0 refuses without release, any other result aborts with release.
    int32_t (*prepare)(void*, const uint8_t*, size_t);
    // Session totals and current queue depth before each scheduled sample poll.
    void (*counters)(void*, const StreamingCountersV1*);
} StreamingSessionHooksExV1;
