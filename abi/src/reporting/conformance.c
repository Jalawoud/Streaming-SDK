#include "streaming.h"
#include <assert.h>
#include <stdatomic.h>
#include <string.h>

#define SPAN(literal) ((streaming_bytes){(const uint8_t *)(literal), sizeof(literal)-1})

struct sink { atomic_int refs, calls; };
static void retain(void *ctx) { atomic_fetch_add(&((struct sink *)ctx)->refs, 1); }
static void release(void *ctx) { atomic_fetch_sub(&((struct sink *)ctx)->refs, 1); }

static void expect(void *expected, streaming_bytes out) {
    assert(expected && out.len == strlen(expected) && !memcmp(expected, out.data, out.len));
}

static int32_t report(void *ctx, streaming_bytes method, streaming_bytes input,
                      streaming_write write, void *writer) {
    struct sink *sink = ctx;
    assert(atomic_load(&sink->refs) == 1);
    expect("reporting.condition", method);
    char data[1024];
    assert(input.len < sizeof(data));
    memcpy(data, input.data, input.len);
    data[input.len] = 0;
    assert(strstr(data, "\"reason\":\"HDR_UNAVAILABLE\""));
    assert(strstr(data, "\"classification\":\"warning\""));
    assert(strstr(data, "\"error\":null"));
    int n = atomic_fetch_add(&sink->calls, 1);
    write(writer, n ? SPAN("") : SPAN("internal"));
    return n ? STREAMING_OK : STREAMING_FAILED;
}

int main(void) {
    struct sink sink = {0};
    streaming_peer peer = {STREAMING_ABI_V1, sizeof peer, &sink, report, retain, release};
    streaming_endpoint *handle = NULL;
    assert(streaming_open_v1(SPAN("reporting"), SPAN("{}"), &peer, &handle,
                             expect, NULL) == STREAMING_OK);
    streaming_bytes request = SPAN("{\"reason\":\"HDR_UNAVAILABLE\"}");
    assert(streaming_call_v1(handle, SPAN("report"), request, expect,
                             "condition delivery failed") == STREAMING_FAILED);
    assert(streaming_call_v1(handle, SPAN("report"), request, expect,
                             "null") == STREAMING_OK);
    assert(streaming_call_v1(handle, SPAN("driver.valid_list"),
                             SPAN("[{\"id\":\"display\",\"requirement\":\"required\"}]"),
                             expect, "true") == STREAMING_OK);
    assert(streaming_close_v1(handle) == STREAMING_OK);
    assert(atomic_load(&sink.refs) == 0 && atomic_load(&sink.calls) == 2);
    return 0;
}
