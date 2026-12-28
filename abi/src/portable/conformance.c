/* One C consumer exercising a peer and a linked native factory through
 * streaming.h. The linked callbacks require only the portable v1 header. */
#include "streaming_resources.h"
#include "../../../host/portable/include/streaming_portable.h"
#include <assert.h>
#include <stdatomic.h>
#include <string.h>

#define SPAN(s) ((streaming_bytes){(const uint8_t *)(s), sizeof(s) - 1})
#define STREAM "{\"session_id\":7,\"generation\":3,\"resuming\":false,\"app_id\":1," \
               "\"width\":2,\"height\":1,\"fps\":60,\"bitrate_bps\":1000000," \
               "\"codec\":\"H264\",\"bit_depth\":\"Eight\",\"chroma\":\"Yuv420\"," \
               "\"hdr_requested\":false,\"audio\":true,\"audio_duration_ms\":5," \
               "\"controller\":false,\"haptics_pcm\":false}"
#define METHOD "\"interface\":\"settings\",\"major\":1,\"operation\":\"get\""
#define REQUEST "{" METHOD ",\"capacity\":1}\n\0"
#define RESULT "{\"action\":\"fulfilled\",\"value\":1}\n\x2a"
#define DONE "{\"action\":\"fulfilled\",\"value\":null}"

struct state { atomic_int refs, closes, observations, services; };
static struct state linked;

static void retain(void *ctx) { atomic_fetch_add(&((struct state *)ctx)->refs, 1); }
static void release(void *ctx) { atomic_fetch_sub(&((struct state *)ctx)->refs, 1); }

static int equal(streaming_bytes a, streaming_bytes b) {
    return a.len == b.len && (!a.len || !memcmp(a.data, b.data, a.len));
}

static void expect(void *ctx, streaming_bytes result) {
    assert(ctx && equal(*(const streaming_bytes *)ctx, result));
}

static void contains(void *ctx, streaming_bytes result) {
    char text[1024];
    assert(ctx && result.len < sizeof text);
    memcpy(text, result.data, result.len);
    text[result.len] = 0;
    assert(strstr(text, ctx));
}

static int32_t peer_call(void *ctx, streaming_bytes method, streaming_bytes input,
                         streaming_write write, void *writer) {
    struct state *peer = ctx;
    assert(atomic_load(&peer->refs) == 1);
    if (equal(method, SPAN("portable.prepare"))) {
        contains("\"services\":true", input);
        streaming_bytes expected = SPAN(RESULT);
        assert(streaming_service_v1(SPAN("portable.invoke"), SPAN(REQUEST),
                                    expect, &expected) == STREAMING_OK);
        write(writer, SPAN("{\"action\":\"fulfilled\",\"value\":{\"rumble_percent\":42}}"));
    } else if (equal(method, SPAN("portable.service"))) {
        assert(equal(input, SPAN(REQUEST)));
        atomic_fetch_add(&peer->services, 1);
        write(writer, SPAN(RESULT));
    } else if (equal(method, SPAN("portable.observe"))) {
        contains("\"view\":\"plane0\"", input);
        streaming_view plane = {0};
        assert(streaming_view_v1(SPAN("plane0"), SPAN("bytes"), &plane) == STREAMING_OK);
        assert(plane.len == 3 && !memcmp(plane.address, "\xff\0\n", 3));
        atomic_fetch_add(&peer->observations, 1);
        write(writer, SPAN(DONE));
    } else {
        assert(equal(method, SPAN("portable.close")) && !input.len);
        atomic_fetch_add(&peer->closes, 1);
        write(writer, SPAN(DONE));
    }
    return STREAMING_OK;
}

static vs_status call(void *ctx, const vs_request *request, uint8_t *out,
                      size_t capacity, size_t *written, vs_outcome *outcome) {
    assert(ctx == &linked && atomic_load(&linked.refs) == 1);
    assert(!strcmp(request->interface_id, "settings") && request->major == 1);
    assert(!strcmp(request->operation, "get") && request->size == 1 && !request->data[0]);
    assert(capacity == 1);
    out[0] = 42;
    *written = 1;
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

static vs_status destroy(void *ctx, vs_outcome *outcome) {
    assert(ctx == &linked && atomic_load(&linked.refs) == 1);
    atomic_fetch_add(&linked.closes, 1);
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

static vs_status create(uint32_t abi, size_t size, vs_plugin *out) {
    assert(abi == VS_ABI_VERSION && size >= sizeof *out);
    *out = (vs_plugin){.abi_version = VS_ABI_VERSION, .struct_size = sizeof *out,
        .context = &linked, .invoke = call, .destroy = destroy};
    return VS_OK;
}

int main(void) {
    struct state state = {0};
    streaming_endpoint *ep = NULL;
    streaming_peer peer = {STREAMING_ABI_V1, sizeof peer, &state, peer_call, retain, release};
    assert(streaming_open_v1(SPAN("portable"),
        SPAN("{\"services\":[{" METHOD "}],\"observe\":[\"opus\"]}"), &peer,
        &ep, expect, NULL) == STREAMING_OK);
    assert(streaming_call_v1(ep, SPAN("attach"), SPAN(""),
        contains, "\"observe\":true") == STREAMING_OK);
    assert(streaming_call_v1(ep, SPAN("prepare"), SPAN("{\"stream\":" STREAM ",\"services\":true}"),
        contains, "\"rumble_percent\":42") == STREAMING_OK);
    streaming_bytes done = SPAN(DONE);
    assert(streaming_call_v1(ep, SPAN("observe"),
        SPAN("{\"stream\":" STREAM ",\"media\":{\"kind\":\"opus\",\"sequence\":1,\"timestamp_ns\":0}}\n\xff\0\n"),
        expect, &done) == STREAMING_OK);
    streaming_view expired = {0};
    assert(streaming_view_v1(SPAN("plane0"), SPAN("bytes"), &expired) == STREAMING_UNSUPPORTED);
    assert(!expired.address && !expired.len);
    assert(streaming_service_v1(SPAN("portable.invoke"), SPAN(REQUEST), contains,
        "unsupported") == STREAMING_UNSUPPORTED);
    assert(streaming_close_v1(ep) == STREAMING_OK);
    assert(!state.refs && state.closes == 1 && state.services == 1 && state.observations == 1);

    vs_entry_fn factory = create;
    streaming_resource slot = {STREAMING_ABI_V1, sizeof slot, SPAN("portable.factory"),
        &factory, sizeof factory, &linked, retain, release};
    assert(streaming_open_v1(SPAN("portable"), SPAN("{\"invoke\":[{" METHOD "}]}"),
        NULL, &ep, expect, NULL) == STREAMING_OK);
    assert(streaming_bind_v1(ep, SPAN("fixture"), &slot, expect, NULL) == STREAMING_OK);
    assert(streaming_call_v1(ep, SPAN("create"), SPAN("\"fixture\""),
        contains, "\"invoke\":true") == STREAMING_OK);
    assert(streaming_bind_v1(ep, SPAN("fixture"), NULL, expect, NULL) == STREAMING_OK);
    assert(linked.refs == 1);
    streaming_bytes expected = SPAN(RESULT);
    assert(streaming_call_v1(ep, SPAN("invoke"), SPAN(REQUEST), expect, &expected) == STREAMING_OK);
    assert(streaming_call_v1(ep, SPAN("close"), SPAN(""), expect, &done) == STREAMING_OK);
    assert(!linked.refs && linked.closes == 1);
    assert(streaming_close_v1(ep) == STREAMING_OK && linked.closes == 1);
    /* A successful transfer empties the slot. A rejection keeps it intact. */
    vs_plugin table;
    assert(create(VS_ABI_VERSION, sizeof table, &table) == VS_OK);
    vs_plugin *transfer = &table;
    slot.kind = SPAN("portable.table");
    slot.address = &transfer;
    slot.len = sizeof transfer;
    table.abi_version = 0;
    assert(streaming_open_v1(SPAN("portable"), SPAN("{\"invoke\":[{" METHOD "}]}"),
        NULL, &ep, expect, NULL) == STREAMING_OK);
    assert(streaming_bind_v1(ep, SPAN("fixture"), &slot, expect, NULL) == STREAMING_OK);
    assert(streaming_call_v1(ep, SPAN("attach_table"), SPAN("\"fixture\""),
        contains, "\"status\":2") == STREAMING_OK);
    assert(streaming_bind_v1(ep, SPAN("fixture"), NULL, expect, NULL) == STREAMING_OK);
    assert(!linked.refs && transfer == &table && linked.closes == 1);
    table.abi_version = VS_ABI_VERSION;
    assert(streaming_bind_v1(ep, SPAN("fixture"), &slot, expect, NULL) == STREAMING_OK);
    assert(streaming_call_v1(ep, SPAN("attach_table"), SPAN("\"fixture\""),
        contains, "\"prepare\":false") == STREAMING_OK);
    assert(streaming_bind_v1(ep, SPAN("fixture"), NULL, expect, NULL) == STREAMING_OK);
    assert(linked.refs == 1);
    assert(streaming_call_v1(ep, SPAN("invoke"), SPAN(REQUEST), expect, &expected) == STREAMING_OK);
    assert(streaming_close_v1(ep) == STREAMING_OK);
    assert(!linked.refs && !transfer && linked.closes == 2);
    return 0;
}
