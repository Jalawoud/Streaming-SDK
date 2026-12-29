/* Use the meter independently, or grant its optional status publication. */
#include "helpers.h"

static StreamingPeerStatus invoke(void *instance, const StreamingPeerHostV1 *host,
                                  StreamingPeerBytes operation, StreamingPeerBytes input,
                                  StreamingPeerBuffer *out, StreamingPeerOutcome *why) {
    (void)instance;
    if (matches(input, "null")) {
        if (matches(operation, "read")) return read_input(host, out, why);
        if (matches(operation, "recall")) return recall(host, out, why);
    }
    int n = number(input, 100);
    if (n < 0) return invalid(why);
    if (matches(operation, "sample")) {
        uint64_t sequence;
        (void)host->publish(STATUS_TOPIC, input, &sequence);
        return emit(out, why, n);
    }
    if (matches(operation, "double")) return emit(out, why, 2 * n);
    if (matches(operation, "remember")) {
        int saved = host->state_put(TEXT("value"), input) == STREAMING_PEER_OK;
        return reply(out, why, saved ? TEXT("true") : TEXT("false"));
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
        TEXT("{\"id\":\"example.meter\",\"major\":1,\"minor\":1,"
             "\"operations\":[\"sample\",\"double\",\"read\",\"remember\",\"recall\"]}"),
        NULL, invoke, NULL
    };
    return STREAMING_PEER_OK;
}
