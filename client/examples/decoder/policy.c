// Independent policy for video-decode/1. The viewer owns the actual
// decoder, device selection, compressed packets and decoded surfaces.
#include "media_provider.h"
#include <stdlib.h>

typedef struct {
    uint32_t classes;
    int small;
} Policy;

static void *configure(const StreamingOpenV1 *info) {
    if (!info || info->size != sizeof(*info) || info->window ||
        !info->width || !info->height || !info->fps ||
        info->width > 8192 || info->height > 8192 || info->fps > 9999) return NULL;
    const char *mode = streaming_setting(info->settings, "mode");
    if (!mode) return NULL;
    Policy policy = {STREAMING_DECODE_SOFTWARE | STREAMING_DECODE_HARDWARE, 0};
    if (!strcmp(mode, "Software only")) policy.classes = STREAMING_DECODE_SOFTWARE;
    else if (!strcmp(mode, "Hardware only")) policy.classes = STREAMING_DECODE_HARDWARE;
    else if (!strcmp(mode, "Adaptive")) {
        uint64_t rate = (uint64_t)info->width * info->height * info->fps;
        policy.small = rate <= UINT64_C(60000000);
    } else if (strcmp(mode, "Follow viewer")) return NULL;
    Policy *p = (Policy *)malloc(sizeof(policy));
    if (p) *p = policy;
    return p;
}

static uint32_t choose(void *context, uint32_t offered) {
    const Policy *p = context;
    uint32_t allowed = p->classes & offered;
    if (p->small && (allowed & STREAMING_DECODE_SOFTWARE)) return STREAMING_DECODE_SOFTWARE;
    return allowed;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDecodePolicyV1 api = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(api),
                 .id = "core.video-decode.policy", .contract = "video-decode/1",
                 .capabilities = STREAMING_DECODE_POLICY, .open = configure, .close = free},
        .choose = choose,
    };
    return &api.base;
}
