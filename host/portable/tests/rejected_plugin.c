/* Test-only v1 registration. It reports an impossible byte count, while
 * writing exactly the available bytes. Rollback must consume one context
 * and report its own warning without changing the startup error. */
#include "streaming_portable.h"
#include <stdlib.h>

static vs_status cleanup(void *context, vs_outcome *outcome) {
    free(context);
    *outcome = (vs_outcome){
        .action = VS_FAILURE, .has_audit_id = 1, .audit_id = 8702,
        .reason = "The optional final report could not be written",
        .effect = "The instance is closed without the report"
    };
    return VS_FAILED;
}

static vs_status observe(void *context, const vs_stream *stream,
                         const vs_media *media, vs_outcome *outcome) {
    (void)context;
    (void)stream;
    (void)media;
    outcome->action = VS_FULFILLED;
    return VS_OK;
}

VS_EXPORT vs_status streaming_plugin_v1(uint32_t abi, size_t size, vs_plugin *plugin) {
    if (abi != VS_ABI_VERSION || size < sizeof(*plugin)) return VS_INCOMPATIBLE;
    if (!plugin) return VS_INVALID;
    void *context = malloc(1);
    if (!context) return VS_UNAVAILABLE;
    *plugin = (vs_plugin){
        .abi_version = VS_ABI_VERSION,
        .struct_size = sizeof(*plugin),
        .context = context,
        .observe = observe,
        .destroy = cleanup
    };
#ifndef VS_TEST_MEDIA_ONLY
    plugin->struct_size += sizeof(void *);
#endif
    return VS_OK;
}
