#ifndef STREAMING_SDK_APPLICATION_H
#define STREAMING_SDK_APPLICATION_H
#include "streaming_resources.h"
#ifdef __cplusplus
extern "C" {
#endif

/* Windows only. Register the table as resource "application.launch" of kind
 * "win32.launch", with len = sizeof(streaming_application_launch). The table,
 * UTF-8 policy JSON and callback code remain immutable and alive while pinned.
 * The trusted distributor authorizes ONE specific application and profile.
 * A controller, remote client or plugin must never supply this registration.
 *
 * create must recheck current authorization, consume its grant once, use only
 * local trusted commands, verify standard-user identity, apply the approved
 * options and attach the process to the registered application.job. A nonempty
 * rendezvous names the host's fixed per-client worker. Neither span may be
 * retained. On success transfer one real owned process HANDLE, not a pseudo
 * handle, to the SDK. On failure clean up any partial process and return NULL.
 * No unwinding across this interface. See application.md for wire contracts.
 */
typedef void *(*streaming_application_create)(void *context, uint32_t app_id,
    streaming_bytes rendezvous, streaming_bytes options);

typedef struct streaming_application_launch {
    uint32_t version;
    uint32_t size;
    void *context;
    streaming_bytes policy;
    streaming_application_create create;
} streaming_application_launch;

#ifdef __cplusplus
}
#endif
#endif
