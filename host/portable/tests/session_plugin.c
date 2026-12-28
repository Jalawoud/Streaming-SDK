/* A standalone plugin shared by the C, C++ and Rust host tests. Only the
 * public header is needed to build this library. No runtime linkage. */
#include "streaming_portable.h"

#include <stdlib.h>
#include <string.h>

typedef struct {
    uint8_t phase;
} session_state;

static vs_status prepare(void *context, const vs_services *services,
                         const vs_stream *stream, vs_plan *plan, vs_outcome *outcome) {
    (void)context;
    (void)services;
    (void)stream;
    plan->fields = VS_STICK_DEADZONE | VS_INVERT_RIGHT_Y | VS_RUMBLE_PERCENT;
    plan->stick_deadzone = 4096;
    plan->invert_right_y = 1;
    plan->rumble_percent = 50;
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

static vs_status event(void *context, const vs_services *services, const vs_stream *stream,
                       uint32_t phase, vs_outcome *outcome) {
    session_state *state = context;
    (void)services;
    (void)stream;
    state->phase = (uint8_t)phase;
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

/* The owning host may read the last phase of this instance only. Zero
 * means the instance has received no events. No session credentials,
 * device IDs or payloads are retained. */
static vs_status invoke(void *context, const vs_request *request, uint8_t *output,
                        size_t capacity, size_t *written, vs_outcome *outcome) {
    const session_state *state = context;
    if (request->major != 1 || strcmp(request->interface_id, "example.session") != 0 ||
        strcmp(request->operation, "phase") != 0) {
        *outcome = (vs_outcome){
            .action = VS_FAILURE,
            .reason = "The plugin exposes only example.session/1 phase",
            .effect = "No other operation was dispatched"
        };
        return VS_UNSUPPORTED;
    }
    if (request->size != 0) {
        *outcome = (vs_outcome){
            .action = VS_FAILURE,
            .reason = "A phase query requires an empty request",
            .effect = "The plugin did not return a phase"
        };
        return VS_INVALID;
    }
    if (capacity == 0) {
        *outcome = (vs_outcome){
            .action = VS_FAILURE,
            .reason = "A phase reply requires one byte of output space",
            .effect = "The plugin did not return a phase"
        };
        return VS_LIMIT;
    }
    output[0] = state->phase;
    *written = 1;
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

static vs_status destroy(void *context, vs_outcome *outcome) {
    free(context);
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

VS_EXPORT vs_status streaming_plugin_v1(uint32_t abi, size_t size, vs_plugin *plugin) {
    const size_t prefix = offsetof(vs_plugin, observe);
    if (abi != VS_ABI_VERSION || (size < sizeof(*plugin) && size != prefix)) {
        return VS_INCOMPATIBLE;
    }
    if (!plugin) {
        return VS_INVALID;
    }
    session_state *state = calloc(1, sizeof(*state));
    if (!state) {
        return VS_UNAVAILABLE;
    }
    /* A session-only host can supply the v1 prefix ending at destroy. */
    const size_t used = size == prefix ? prefix : sizeof(*plugin);
    const vs_plugin table = {
        .abi_version = VS_ABI_VERSION,
        .struct_size = (uint32_t)used,
        .context = state,
        .prepare = prepare,
        .event = event,
        .invoke = invoke,
        .destroy = destroy
    };
    memcpy(plugin, &table, used);
    return VS_OK;
}
