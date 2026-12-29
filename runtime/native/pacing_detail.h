#pragma once
#include "../../client/include/pacing_provider.h"

/* The optional value is already cached by the worker bridge. Never perform
 * an additional RPC or ask a viewer to run on the presentation thread. */
#ifdef STREAMING_SESSION_HOOKS
extern void streaming_pacing_detail(StreamingPacingDetailV1);
typedef struct { char key[65], value[129]; } StreamingPendingSetting;
extern StreamingPendingSetting streaming_pacing_setting(void);
static inline void streaming_publish_detail(const StreamingPacingV1 *api, Policy *policy)
{
    StreamingPacingDetailV1 value = {0};
    if (streaming_pacing_has_detail(api) && api->detail(policy, &value) == 1)
        streaming_pacing_detail(value);
    if (streaming_pacing_has_apply_setting(api)) {
        const StreamingPendingSetting update = streaming_pacing_setting();
        if (update.key[0]) api->apply_setting(policy, update.key, update.value);
    }
}
#else
#define streaming_publish_detail(api, policy) ((void)0)
#endif
