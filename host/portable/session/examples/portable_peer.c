/* Optional cooperation with tests/session_plugin.c. The host may independently
 * withhold the import, either callback, or the status export. */
#include "streaming_portable.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint8_t observed;
    uint8_t own;
} state;

static int sample(state *s, const vs_services *services) {
    const vs_request request = {"example.session", "phase", 1, NULL, 0};
    size_t written = 0;
    vs_outcome response = {0};
    uint8_t value = 0;
    if (services && services->invoke &&
        services->invoke(services->context, &request, &value, 1, &written, &response) == VS_OK &&
        written == 1 && value <= VS_APP_RETIRING) {
        s->observed = value;
        return 1;
    }
    s->observed = 255;
    return 0;
}

static vs_status prepare(void *context, const vs_services *services,
                         const vs_stream *stream, vs_plan *plan, vs_outcome *outcome) {
    (void)stream;
    plan->fields = VS_HAPTICS_PERCENT;
    plan->haptics_percent = 80;
    if (sample(context, services)) {
        plan->fields |= VS_PREFER_ENCODER;
        memcpy(plan->prefer_encoder, "software", sizeof("software"));
    }
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

static vs_status event(void *context, const vs_services *services, const vs_stream *stream,
                       uint32_t phase, vs_outcome *outcome) {
    (void)stream;
    state *s = context;
    s->own = (uint8_t)phase;
    sample(s, services);
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

/* Return two binary bytes. 255 means the optional peer was unavailable. */
static vs_status invoke(void *context, const vs_request *request, uint8_t *output,
                        size_t capacity, size_t *written, vs_outcome *outcome) {
    if (request->major != 2 || strcmp(request->interface_id,"example.preferences") ||
        strcmp(request->operation, "status") || request->size || capacity < 2) {
        *outcome = (vs_outcome){ .action = VS_FAILURE,
            .reason = "Expected an empty status query and two output bytes",
            .effect = "No status was returned" };
        return VS_INVALID;
    }
    const state *s = context;
    output[0] = s->own;
    output[1] = s->observed;
    *written = 2;
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

static vs_status destroy(void *context, vs_outcome *outcome) {
    free(context);
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

VS_EXPORT vs_status streaming_plugin_v1(uint32_t abi, size_t size, vs_plugin *plugin) {
    if (abi != VS_ABI_VERSION || size != sizeof(*plugin) || !plugin) return VS_INCOMPATIBLE;
    state *s = calloc(1, sizeof(*s));
    if (!s) return VS_UNAVAILABLE;
    *plugin = (vs_plugin){
        .abi_version = VS_ABI_VERSION,
        .struct_size = sizeof(*plugin),
        .context = s, .prepare = prepare, .event = event, .invoke = invoke, .destroy = destroy
    };
    return VS_OK;
}
