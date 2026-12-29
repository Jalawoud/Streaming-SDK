/* Test only. Report closure after the parent closes the request stream.
 * The production peer protocol accepts no unsolicited messages. */
#include "../../examples/helpers.h"

static int live;
static StreamingPeerStatus start(void **context) {
    *context = &live;
    ++live;
    return STREAMING_PEER_OK;
}

static void finish(void *context) {
    fputs(context == &live && --live == 0 ? "closed=1" : "invalid", stdout);
    fflush(stdout);
}

static StreamingPeerStatus status(void *context, const StreamingPeerHostV1 *host,
                                  StreamingPeerBytes method, StreamingPeerBytes input,
                                  StreamingPeerBuffer *out, StreamingPeerOutcome *why) {
    (void)input;
    if (context != &live || !host || !matches(method, "live")) return invalid(why);
    return emit(out, why, live);
}

STREAMING_PEER_EXPORT StreamingPeerStatus streaming_peer_query_v1(uint32_t version,
                                                                  size_t size,
                                                                  StreamingPeerV1 *table) {
    if (version != STREAMING_PEER_ABI || size < sizeof *table || !table)
        return STREAMING_PEER_INCOMPATIBLE;
    *table = (StreamingPeerV1){
        STREAMING_PEER_ABI, sizeof *table,
        TEXT("{\"id\":\"test.closing\",\"major\":1,\"minor\":0,\"operations\":[\"live\"]}"),
        start, status, finish
    };
    return STREAMING_PEER_OK;
}
