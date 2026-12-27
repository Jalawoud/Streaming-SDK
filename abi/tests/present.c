#include "streaming_present.h"
#include <assert.h>

struct trace {
    int calls;
    int frame;
    int result;
};

static int32_t present(void *context) {
    struct trace *trace = context;
    assert(trace->frame == 42);
    ++trace->calls;
    return -77;
}

static int32_t overlay(void *context, streaming_present_next next, void *token) {
    struct trace *trace = context;
    ++trace->frame;
    trace->result = next(token);
    assert(next(token) == STREAMING_PRESENT_USED);
    return STREAMING_PRESENT_ACCEPTED;
}

static int32_t skip(void *context, streaming_present_next next, void *token) {
    (void)context;
    (void)next;
    (void)token;
    return STREAMING_PRESENT_SKIPPED;
}

static int32_t malformed(void *context, streaming_present_next next, void *token) {
    (void)context;
    (void)next;
    (void)token;
    return 123;
}

int main(void) {
    struct trace trace = {0, 41, 0};
    assert(streaming_present_v1(NULL, &trace, present, &trace) == STREAMING_PRESENT_INVALID);
    assert(streaming_present_v1(skip, NULL, NULL, NULL) == STREAMING_PRESENT_INVALID);
    assert(streaming_present_v1(skip, NULL, present, &trace) == STREAMING_PRESENT_SKIPPED);
    assert(streaming_present_v1(malformed, NULL, present, &trace) == STREAMING_PRESENT_INVALID);
    assert(trace.calls == 0);
    assert(streaming_present_v1(overlay, &trace, present, &trace) == STREAMING_PRESENT_ACCEPTED);
    assert(trace.calls == 1 && trace.result == -77);
    return 0;
}
