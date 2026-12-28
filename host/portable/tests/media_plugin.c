/* Test-only observation receipts. This fixture never writes, retains or
 * serializes pixels, audio, native handles or session data. */
#include "streaming_portable.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint64_t samples;
} observer;

static vs_status observe(void *context, const vs_stream *stream,
                         const vs_media *media, vs_outcome *outcome) {
    (void)stream;
    observer *state = context;
    if (++state->samples == 1) {
        /* Exercise diagnostic delivery without affecting the media result. */
        *outcome = (vs_outcome){
            .action = VS_DEGRADED,
            .reason = "Media fixture observed the first sample",
            .effect = "The host continues with the original media",
            .has_audit_id = 1,
            .audit_id = 1000 + media->kind
        };
    } else {
        outcome->action = VS_FULFILLED;
    }
    return VS_OK;
}

static vs_status invoke(void *context, const vs_request *request,
                        uint8_t *output, size_t capacity, size_t *written,
                        vs_outcome *outcome) {
    const observer *state = context;
    if (request->major != 1 || strcmp(request->interface_id, "example.media") != 0 ||
        strcmp(request->operation, "count") != 0 || request->size != 0) {
        *outcome = (vs_outcome){
            .action = VS_FAILURE,
            .reason = "The media fixture only supports empty count requests on example.media/1",
            .effect = "No operation was dispatched"
        };
        return VS_UNSUPPORTED;
    }
    if (capacity < 8) {
        *outcome = (vs_outcome){
            .action = VS_FAILURE,
            .reason = "The media counter requires eight bytes",
            .effect = "The counter could not be returned"
        };
        return VS_LIMIT;
    }
    for (unsigned i = 0; i < 8; ++i) {
        output[i] = (uint8_t)(state->samples >> (8*i));
    }
    *written = 8;
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

static vs_status destroy(void *context, vs_outcome *outcome) {
    free(context);
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

VS_EXPORT vs_status streaming_plugin_v1(uint32_t abi, size_t size, vs_plugin *plugin) {
    if (abi != VS_ABI_VERSION || size < sizeof(*plugin)) return VS_INCOMPATIBLE;
    if (!plugin) return VS_INVALID;
    observer *state = calloc(1, sizeof(*state));
    if (!state) return VS_UNAVAILABLE;
    *plugin = (vs_plugin){
        .abi_version = VS_ABI_VERSION, .struct_size = sizeof(*plugin),
        .context = state, .invoke = invoke, .destroy = destroy, .observe = observe
    };
    return VS_OK;
}
