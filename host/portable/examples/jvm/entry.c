#include <streaming_portable.h>
#include <string.h>

vs_status create_controller(const char *name, vs_plugin *out);

VS_EXPORT vs_status streaming_plugin_v1(uint32_t abi, size_t size, vs_plugin *out) {
    const size_t prefix = offsetof(vs_plugin, observe);
    if (abi != VS_ABI_VERSION || (size != prefix && size < sizeof(*out))) return VS_INCOMPATIBLE;
    if (!out) return VS_INVALID;

    /* The JNI binding returns a full table. These session-only examples
     * can also serve a host built before the optional observer field. */
    vs_plugin controller;
    vs_status status = create_controller(CONTROLLER_CLASS, &controller);
    if (status != VS_OK) return status;
    const size_t used = size == prefix ? prefix : sizeof(controller);
    controller.struct_size = (uint32_t)used;
    memcpy(out, &controller, used);
    return VS_OK;
}
