/* A library that depends on the real test plugin but exports no factory.
 * dlsym(handle, ...) can still resolve its dependency's entry point. */
#include "streaming_portable.h"

extern vs_status streaming_plugin_v1(uint32_t, size_t, vs_plugin *);
VS_EXPORT vs_entry_fn dependency_entry(void) { return streaming_plugin_v1; }
