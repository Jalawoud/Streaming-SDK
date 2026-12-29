/* A standalone percentage display. An optional compatible meter supplies
 * a two-pixel-per-percent scale and an event stream with a local cursor. */
#include "helpers.h"
#include <stdlib.h>

static StreamingPeerStatus open_panel(void **instance) {
    *instance = calloc(1, sizeof(uint64_t));
    return *instance ? STREAMING_PEER_OK : STREAMING_PEER_FAILED;
}

static StreamingPeerStatus invoke(void *instance, const StreamingPeerHostV1 *host,
                                  StreamingPeerBytes operation, StreamingPeerBytes input,
                                  StreamingPeerBuffer *out, StreamingPeerOutcome *why) {
    StreamingPeerMethod method = {TEXT("example.meter"), TEXT("double"), 1, 1};
    if (matches(operation, "show")) {
        int n = number(input, 100);
        if (n < 0) return invalid(why);
        uint16_t minor = 0;
        if (host->resolve(method, &minor) != STREAMING_PEER_OK || minor < method.min_minor)
            return emit(out, why, n);
        uint8_t data[3];
        StreamingPeerBuffer scaled = {data, sizeof data, 0};
        if (host->invoke(method, input, &scaled, NULL) == STREAMING_PEER_OK) {
            int value = number((StreamingPeerBytes){data, scaled.size}, 200);
            if (value >= 0) return emit(out, why, value);
        }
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
