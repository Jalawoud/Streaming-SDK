/* A standalone percentage display. An optional compatible meter supplies
 * a two-pixel-per-percent scale and an event stream with a local cursor. */
#include "helpers.h"
#include <stdlib.h>

/* The consuming library owns this table. Its function and context never
 * cross a process boundary. Rebind inside every callback, even for peers
 * explicitly approved to share one process. */
typedef struct MeterV1 {
    const StreamingPeerHostV1 *host;
    StreamingPeerStatus (*scale)(const StreamingPeerHostV1 *, int percent, int *pixels);
} MeterV1;

static StreamingPeerMethod scale_method(void) {
    return (StreamingPeerMethod){TEXT("example.meter"), TEXT("double"), 1, 1};
}

static StreamingPeerStatus scale(const StreamingPeerHostV1 *host, int percent, int *pixels) {
    if (!pixels || percent < 0 || percent > 100) return STREAMING_PEER_INVALID;
    char digits[4];
    int len = snprintf(digits, sizeof digits, "%d", percent);
    if (len <= 0 || (size_t)len >= sizeof digits) return STREAMING_PEER_INVALID;
    StreamingPeerBytes request = {(const uint8_t *)digits, (size_t)len};
    uint8_t data[3];
    StreamingPeerBuffer scaled = {data, sizeof data, 0};
    StreamingPeerStatus rc = host->invoke(scale_method(), request, &scaled, NULL);
    if (rc != STREAMING_PEER_OK) return rc;
    int value = number((StreamingPeerBytes){data, scaled.size}, 200);
    if (value < 0) return STREAMING_PEER_INVALID;
    *pixels = value;
    return STREAMING_PEER_OK;
}

static MeterV1 bind_meter(const StreamingPeerHostV1 *host) {
    StreamingPeerMethod method = scale_method();
    uint16_t minor = 0;
    if (host->resolve(method, &minor) != STREAMING_PEER_OK || minor < method.min_minor)
        return (MeterV1){0};
    return (MeterV1){host, scale};
}

static StreamingPeerStatus open_panel(void **instance) {
    *instance = calloc(1, sizeof(uint64_t));
    return *instance ? STREAMING_PEER_OK : STREAMING_PEER_FAILED;
}

static StreamingPeerStatus invoke(void *instance, const StreamingPeerHostV1 *host,
                                  StreamingPeerBytes operation, StreamingPeerBytes input,
                                  StreamingPeerBuffer *out, StreamingPeerOutcome *why) {
    if (matches(operation, "show")) {
        int n = number(input, 100);
        if (n < 0) return invalid(why);
        MeterV1 meter = bind_meter(host);
        if (!meter.scale) return emit(out, why, n);
        int pixels;
        if (meter.scale(meter.host, n, &pixels) == STREAMING_PEER_OK)
            return emit(out, why, pixels);
        StreamingPeerStatus result = emit(out, why, n);
        if (result == STREAMING_PEER_OK) {
            why->action = STREAMING_PEER_FALLBACK;
            strcpy(why->reason, "The selected meter did not supply a valid scale");
            strcpy(why->effect, "The panel shows its original percentage");
        }
        return result;
    }
    if (!matches(input, "null")) return invalid(why);
    if (matches(operation, "read")) return read_input(host, out, why);
    if (matches(operation, "recall")) return recall(host, out, why);
    if (matches(operation, "forward")) {
        /* Asking a peer to read must retain the panel's file restrictions. */
        StreamingPeerMethod method = scale_method();
        method.operation = TEXT("read");
        if (host->invoke(method, input, out, NULL) == STREAMING_PEER_OK) {
            why->action = STREAMING_PEER_FULFILLED;
            return STREAMING_PEER_OK;
        }
        return reply(out, why, TEXT("null"));
    }
    if (matches(operation, "status") || matches(operation, "next")) {
        uint8_t data[3];
        StreamingPeerBuffer event = {data, sizeof data, 0};
        uint64_t last = 0, missed = 0;
        int next = matches(operation, "next");
        StreamingPeerStatus result = host->read_event(STATUS_TOPIC,
            next ? STREAMING_PEER_NEXT : STREAMING_PEER_LATEST,
            next ? (uint64_t *)instance : &last, &missed, &event, NULL);
        if (result != STREAMING_PEER_OK) return reply(out, why, TEXT("null"));
        return emit(out, why, number((StreamingPeerBytes){data, event.size}, 100));
    }
    return invalid(why);
}

STREAMING_PEER_EXPORT StreamingPeerStatus streaming_peer_query_v1(uint32_t version,
                                                                   size_t size,
                                                                   StreamingPeerV1 *table) {
    if (version != STREAMING_PEER_ABI || size < sizeof *table || !table)
        return STREAMING_PEER_INCOMPATIBLE;
    *table = (StreamingPeerV1){
        STREAMING_PEER_ABI, sizeof *table,
        TEXT("{\"id\":\"example.panel\",\"major\":1,\"minor\":0,"
             "\"operations\":[\"show\",\"forward\",\"status\",\"next\",\"read\",\"recall\"]}"),
        open_panel, invoke, free
    };
    return STREAMING_PEER_OK;
}
