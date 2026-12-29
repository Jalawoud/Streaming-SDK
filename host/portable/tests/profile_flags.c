/* Portable v1 profile used by the signed lifecycle and cooperation tests.
 * Retain only the latest PLAY's stream flags and a short event record. */
#include "streaming_portable.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint8_t flags;
    uint8_t events[16];
    size_t count;
} profile;

static vs_status invalid(vs_outcome *outcome) {
    *outcome = (vs_outcome){.action = VS_FAILURE,
                            .reason = "Invalid profile request or sequence",
                            .effect = "No profile response was produced"};
    return VS_INVALID;
}

static vs_status prepare(void *context, const vs_services *services,
                         const vs_stream *stream, vs_plan *plan, vs_outcome *outcome) {
    (void)services;
    const uint32_t flags = stream->flags;
    profile *state = context;
    state->flags = (uint8_t)flags;
    state->count = 0;
    *plan = (vs_plan){
        .fields = VS_INVERT_LEFT_Y | VS_RUMBLE_PERCENT,
        .invert_left_y = (flags & VS_CONTROLLER) != 0,
        .rumble_percent = (flags & VS_RESUMING) ? 65 : 90,
    };
    if (flags & VS_HDR_REQUESTED) {
        plan->fields |= VS_PREFER_ENCODER;
        memcpy(plan->prefer_encoder, "hdr10", sizeof("hdr10"));
    }
    if (flags & VS_HAPTICS_PCM) {
        plan->fields |= VS_HAPTICS_PERCENT;
        plan->haptics_percent = (flags & VS_AUDIO) ? 60 : 80;
    }
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

static vs_status event(void *context, const vs_services *services, const vs_stream *stream,
                       uint32_t phase, vs_outcome *outcome) {
    (void)services;
    profile *state = context;
    if (state->count == sizeof(state->events) || state->flags != stream->flags)
        return invalid(outcome);
    switch (phase) {
    case VS_PREPARING:
    case VS_ACTIVATED:
    case VS_CONNECTED:
    case VS_PAUSED:
    case VS_ABORTED:
    case VS_ENDED:
    case VS_APP_STARTING:
    case VS_APP_RUNNING:
    case VS_APP_LAUNCH_FAILED:
    case VS_APP_STATUS_UNAVAILABLE:
    case VS_APP_EXITED:
    case VS_APP_UNSUCCESSFUL_EXIT:
    case VS_APP_RETIRING:
        state->events[state->count++] = (uint8_t)phase;
        outcome->action = VS_FULFILLED;
        return VS_OK;
    default:
        return invalid(outcome);
    }
}

static vs_status invoke(void *context, const vs_request *request, uint8_t *output,
                        size_t capacity, size_t *written, vs_outcome *outcome) {
    const profile *state = context;
    if (request->major != 1 || strcmp(request->interface_id, "example.session") ||
        strcmp(request->operation, "signals") || request->size || capacity < 1 + state->count)
        return invalid(outcome);
    output[0] = state->flags;
    memcpy(output + 1, state->events, state->count);
    *written = 1 + state->count;
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

static vs_status destroy(void *context, vs_outcome *outcome) {
    free(context);
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

VS_EXPORT vs_status streaming_plugin_v1(uint32_t abi, size_t size, vs_plugin *plugin) {
    if (abi != VS_ABI_VERSION || size != sizeof(*plugin)) return VS_INCOMPATIBLE;
    if (!plugin) return VS_INVALID;
    profile *state = calloc(1, sizeof(*state));
    if (!state) return VS_UNAVAILABLE;
    *plugin = (vs_plugin){.abi_version = VS_ABI_VERSION, .struct_size = sizeof(*plugin),
                          .context = state, .prepare = prepare, .event = event,
                          .invoke = invoke, .destroy = destroy};
    return VS_OK;
}
