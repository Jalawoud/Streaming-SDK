/* Test-only C client. All inputs below are fixed contract cases. */
#include "../../examples/helpers.h"

static int instances;

static StreamingPeerStatus start(void **context) {
    ++instances;
    *context = &instances;
    return STREAMING_PEER_OK;
}

static void stop(void *context) {
    if (context == &instances) --instances;
}

static int marker(void) {
#if defined(_WIN32)
    static const wchar_t path[] = {
#else
    static const unsigned char path[] = {
#endif
#include "marker.inc"
        , 0
    };
#if defined(_WIN32)
    FILE *file = _wfopen(path, L"rb");
#else
    FILE *file = fopen((const char *)path, "rb");
#endif
    if (!file) return 0;
    int value = fgetc(file);
    fclose(file);
    return value;
}

/* The test returns the actual status from the adapter. Do not let the
 * library substitute its own interpretation of a failed callback. */
static StreamingPeerStatus exercise(const StreamingPeerHostV1 *host, StreamingPeerBytes input,
                                     StreamingPeerBuffer *out, StreamingPeerOutcome *why) {
    uint64_t sequence = 0;
    uint64_t missed = 0;
    if (input.size >= 2 && input.data[0] == '[' && input.data[input.size - 1] == ']') {
        /* The fixture sends a single value inside a one-item array. */
        StreamingPeerBytes body = {input.data + 1, input.size - 2};
        int code = host->publish(STATUS_TOPIC, body, &sequence);
        return emit(out, why, code);
    }
    if (matches(input, "\"empty\"") || matches(input, "\"latest\"")) {
        int code = host->read_event(STATUS_TOPIC, STREAMING_PEER_LATEST,
                                    &sequence, &missed, out, NULL);
        if (matches(input, "\"empty\"")) {
            if (code != STREAMING_PEER_EMPTY || sequence || missed || out->size) return invalid(why);
            return emit(out, why, code);
        }
        if (code != STREAMING_PEER_OK || !sequence || missed) return invalid(why);
        why->action = STREAMING_PEER_FULFILLED;
        return STREAMING_PEER_OK;
    }
    if (matches(input, "\"meter\"") || matches(input, "\"later\"")) {
        StreamingPeerMethod peer = {TEXT("example.meter"), TEXT("double"), 1, 1};
        if (matches(input, "\"later\"")) peer.min_minor = 2;
        uint16_t minor = 0;
        int code = host->resolve(peer, &minor);
        if (code == STREAMING_PEER_OK && minor != 1) return invalid(why);
        return emit(out, why, code);
    }
    if (matches(input, "\"fallback\"") || matches(input, "\"degraded\"")) {
        if (emit(out, why, 42) != STREAMING_PEER_OK) return invalid(why);
        why->action = matches(input, "\"fallback\"") ?
            STREAMING_PEER_FALLBACK : STREAMING_PEER_DEGRADED;
        strcpy(why->reason, "The optional sample expired");
        strcpy(why->effect, "The cached sample was used");
        return STREAMING_PEER_OK;
    }
    if (matches(input, "\"value_limit\"")) {
        static const uint8_t too_many[STREAMING_PEER_MAX_VALUE + 1];
        StreamingPeerBytes bytes = {too_many, sizeof too_many};
        int code = host->state_put(TEXT("bounded"), bytes);
        if (code != STREAMING_PEER_LIMIT || host->state_get(TEXT("bounded"), out) != STREAMING_PEER_EMPTY)
            return invalid(why);
        return emit(out, why, code);
    }
    if (matches(input, "\"event_limit\"")) {
        static const uint8_t too_many[STREAMING_PEER_MAX_EVENT + 1];
        StreamingPeerBytes bytes = {too_many, sizeof too_many};
        int code = host->publish(STATUS_TOPIC, bytes, &sequence);
        if (code != STREAMING_PEER_LIMIT || sequence) return invalid(why);
        return emit(out, why, code);
    }
    if (input.size == STREAMING_PEER_MAX_PAYLOAD && out->capacity == STREAMING_PEER_MAX_PAYLOAD)
        return reply(out, why, input);
    return invalid(why);
}

static StreamingPeerStatus check(void *context, const StreamingPeerHostV1 *host,
                                 StreamingPeerBytes method, StreamingPeerBytes input,
                                 StreamingPeerBuffer *out, StreamingPeerOutcome *why) {
    if (context != &instances || !matches(method, "check") ||
        host->abi_version != STREAMING_PEER_ABI || host->struct_size != sizeof *host)
        return invalid(why);
    if (matches(input, "\"instances\"")) return emit(out, why, instances);
    if (matches(input, "\"direct\"")) return emit(out, why, marker());

    StreamingPeerMethod me = {TEXT("test.contract"), TEXT("check"), 1, 0};
    uint16_t minor;
    if (matches(input, "\"version\"")) {
        me.min_minor = 1;
        return emit(out, why, host->resolve(me, &minor));
    }
    if (matches(input, "\"budget\"")) {
        for (int n = 0; n < 65; ++n) {
            int code = host->resolve(me, &minor);
            if (code != STREAMING_PEER_OK) {
                if (code == STREAMING_PEER_LIMIT && n != 64) return invalid(why);
                return emit(out, why, code);
            }
        }
        return invalid(why);
    }
    if (matches(input, "\"recurse\"")) {
        int code = host->invoke(me, TEXT("\"instances\""), out, NULL);
        return emit(out, why, code);
    }
    if (matches(input, "\"receipt\"") || matches(input, "\"failure\"")) {
        StreamingPeerMethod peer = {TEXT("example.meter"), TEXT("double"), 1, 1};
        int ok = matches(input, "\"receipt\"");
        uint8_t data[3];
        StreamingPeerBuffer value = {data, sizeof data, 0};
        int code = host->invoke(peer, ok ? TEXT("14") : TEXT("999"), &value, out);
        if (ok && (code != STREAMING_PEER_OK || value.size != 2 || memcmp(data, "28", 2)))
            return invalid(why);
        if (!ok && (code != STREAMING_PEER_FAILED || value.size)) return invalid(why);
        why->action = STREAMING_PEER_FULFILLED;
        return STREAMING_PEER_OK;
    }
    if (matches(input, "\"oldest\"")) {
        uint64_t cursor = 0, missed = 0;
        uint8_t data[3];
        StreamingPeerBuffer value = {data, 1, 0};
        StreamingPeerBuffer publisher = {out->data + 1, out->capacity - 2, 0};
        if (host->read_event(STATUS_TOPIC, STREAMING_PEER_NEXT, &cursor, &missed,
                             &value, &publisher) != STREAMING_PEER_LIMIT || cursor != 0)
            return invalid(why);
        value.capacity = sizeof data;
        if (host->read_event(STATUS_TOPIC, STREAMING_PEER_NEXT, &cursor, &missed,
                             &value, &publisher) != STREAMING_PEER_OK ||
            cursor != 2 || missed != 1 || value.size != 2 || memcmp(data, "17", 2))
            return invalid(why);
        /* The SDK restricts installation IDs to JSON-safe identifiers. */
        out->data[0] = out->data[1 + publisher.size] = '"';
        out->size = publisher.size + 2;
        why->action = STREAMING_PEER_FULFILLED;
        return STREAMING_PEER_OK;
    }

    if (matches(input, "\"unknown\"")) {
        me.operation = TEXT("removed");
        return emit(out, why, host->resolve(me, &minor));
    }
    if (matches(input, "\"codes\"")) {
        /* Compare the numeric ABI on both sides independently. A matching
         * code map is distinct from observing a particular broker result. */
        char codes[192];
        int n = snprintf(codes, sizeof codes,
                         "[%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%d,%d]",
                         STREAMING_PEER_ABI, STREAMING_PEER_OK, STREAMING_PEER_EMPTY,
                         STREAMING_PEER_DENIED, STREAMING_PEER_MISSING,
                         STREAMING_PEER_INCOMPATIBLE, STREAMING_PEER_UNKNOWN,
                         STREAMING_PEER_INVALID, STREAMING_PEER_LIMIT, STREAMING_PEER_BUSY,
                         STREAMING_PEER_UNAVAILABLE, STREAMING_PEER_FAILED,
                         STREAMING_PEER_FULFILLED, STREAMING_PEER_FALLBACK,
                         STREAMING_PEER_DEGRADED, STREAMING_PEER_FAILURE,
                         STREAMING_PEER_MAX_PAYLOAD, STREAMING_PEER_MAX_EVENT,
                         STREAMING_PEER_MAX_VALUE);
        if (n <= 0 || (size_t)n >= sizeof codes) return invalid(why);
        return reply(out, why, (StreamingPeerBytes){(const uint8_t *)codes, (size_t)n});
    }
    if (!matches(input, "\"missing\"") && !matches(input, "\"malformed\"") &&
        !matches(input, "\"oversized\"") && !matches(input, "\"header\"") &&
        !matches(input, "\"unsafe_text\""))
        return exercise(host, input, out, why);

    /* Exercise validation of incorrect replies without writing beyond a buffer. */
    if (matches(input, "\"malformed\"")) return reply(out, why, TEXT("{"));
    if (emit(out, why, 7) != STREAMING_PEER_OK) return invalid(why);
    if (matches(input, "\"missing\"")) why->action = 0;
    if (matches(input, "\"oversized\"")) out->size = out->capacity + 1;
    if (matches(input, "\"header\"")) out->data = NULL;
    if (matches(input, "\"unsafe_text\"")) {
        why->action = STREAMING_PEER_DEGRADED;
        strcpy(why->reason, "line\nbreak");
        strcpy(why->effect, "test effect");
    }
    return STREAMING_PEER_OK;
}

STREAMING_PEER_EXPORT StreamingPeerStatus streaming_peer_query_v1(uint32_t version,
                                                                   size_t size,
                                                                   StreamingPeerV1 *table) {
    if (version != STREAMING_PEER_ABI || size < sizeof *table || !table)
        return STREAMING_PEER_INCOMPATIBLE;
    *table = (StreamingPeerV1){
        STREAMING_PEER_ABI, sizeof *table,
        TEXT("{\"id\":\"test.contract\",\"major\":1,\"minor\":0,\"operations\":[\"check\"]}"),
        start, check, stop
    };
    return STREAMING_PEER_OK;
}
