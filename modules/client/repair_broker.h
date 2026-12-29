#pragma once
#include "repair_provider.h"
#include "core-repair/wire.h"

#ifdef __cplusplus
extern "C" {
#endif

// The path identifies the verified package binding. The ordinary open slot is
// deliberately unusable here, since the table does not carry this identity.
const StreamingMediaV1 *streaming_repair_broker(void);
int streaming_repair_probe(const void *path);
void *streaming_repair_open(const void *path, const StreamingOpenV1 *info);

// Trusted host adapter only. The callback translates to the independently
// selected worker. The process receiving the request never sees a device,
// host pointer, framebuffer, shader or executable command.
typedef int32_t (*StreamingRepairPlanFn)(void *, const RepairRequest *, uint32_t,
                                         RepairDecision *, uint32_t *);
void *streaming_repair_policy_open(const StreamingOpenV1 *info, void *owner,
                                   StreamingRepairPlanFn plan);
#ifdef __cplusplus
}
#endif
