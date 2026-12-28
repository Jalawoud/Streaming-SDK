/* Deliberately malformed replies for the SDK's shared outcome test. */
#include "streaming_portable.h"
#include <string.h>

static vs_status prepare(void *context, const vs_services *services, const vs_stream *stream,
                         vs_plan *plan, vs_outcome *outcome) {
    (void)context;
    if (services || stream->codec != VS_AV1 ||
        stream->generation != UINT64_MAX || stream->bit_depth != 10 ||
        stream->chroma != 444 || stream->flags != (VS_RESUMING | VS_CONTROLLER)) {
        return VS_INVALID;
    }
    *plan = (vs_plan){
        .fields = VS_STICK_DEADZONE | VS_INVERT_LEFT_Y | VS_PREFER_ENCODER,
        .stick_deadzone = 0, .invert_left_y = 0, .prefer_encoder = "fixture/test"
    };
    switch (stream->app_id) {
    case 1: /* delivered */
    case 8: /* recovery */
        outcome->action = VS_FULFILLED;
        return VS_OK;
    case 2: /* idle */
        plan->fields = 0;
        outcome->action = VS_FULFILLED;
        return VS_OK;
    case 3: /* explained fallback */
        *outcome = (vs_outcome){
            .action = VS_FALLBACK, .has_audit_id = 1, .audit_id = 73,
            .reason = "The preferred profile is unavailable",
            .effect = "This session uses the alternate profile"
        };
        return VS_OK;
    case 4:
        *outcome = (vs_outcome){
            .action = VS_FAILURE, .has_audit_id = 1, .audit_id = 74,
            .reason = "Profile access was denied", .effect = "The profile was not read"
        };
        return VS_DENIED;
    case 5: /* unanswered */
        return VS_OK;
    case 6:
        *outcome = (vs_outcome){.action = VS_FALLBACK, .has_audit_id = 1, .audit_id = 76};
        return VS_OK;
    default: /* success contradicts the failure disposition */
        *outcome = (vs_outcome){
            .action = VS_FAILURE, .reason = "No profile", .effect = "No setting was selected"
        };
        return VS_OK;
    }
}

VS_EXPORT vs_status streaming_plugin_v1(uint32_t abi, size_t size, vs_plugin *plugin) {
    if (abi != VS_ABI_VERSION || size < sizeof(*plugin)) return VS_INCOMPATIBLE;
    if (!plugin) return VS_INVALID;
    *plugin = (vs_plugin){
        .abi_version = VS_ABI_VERSION, .struct_size = sizeof(*plugin), .prepare = prepare
    };
    return VS_OK;
}
