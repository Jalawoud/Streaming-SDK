/* Only exact, independent synthetic contacts may add X and Y. */
#include "provider_extensions.h"
#include <stdlib.h>

static void *open_dual(const StreamingOpenV1 *info) {
    return info && info->size >= sizeof(*info) ? calloc(1, 1) : NULL;
}

static int32_t map(void *ctx, const StreamingPadSnapshotV1 *in,
                   StreamingPadV1 *out, uint32_t count) {
    if (!ctx || count > 1) return -1;
    if (!count) return 0;
    if (!in->token || in->family != 4 || in->slot != 0) return -1;
    *out = (StreamingPadV1){.buttons = in->buttons};
    if (in->capabilities == 0) {
        /* The test toggles consent while both contacts are still down. */
        return (in->fingers[0] || in->fingers[1] || in->contact[0][0][2] != 0 ||
                in->contact[1][1][2] != 0) ? -1 : 0;
    }
    if (!(in->capabilities & STREAMING_PAD_TOUCH) ||
        !(in->capabilities & STREAMING_PAD_SECOND_TOUCH)) return -1;
    if (in->fingers[0] == 1 && in->contact[0][0][0] == 0.75f &&
        in->contact[0][0][1] == 0.25f && in->contact[0][0][2] == 0.625f)
        out->buttons |= 0x4000;
    if (in->fingers[1] == 2 && in->contact[1][1][0] == 0.125f &&
        in->contact[1][1][1] == 0.875f && in->contact[1][1][2] == 0.5f)
        out->buttons |= 0x8000;
    return 0;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingPadSnapshotSourceV1 api = {
        .base = {
            .version = STREAMING_MEDIA_ABI,
            .size = sizeof(StreamingPadSnapshotSourceV1),
            .id = "core.controller-source.dual",
            .contract = "controller-source/1",
            .capabilities = STREAMING_PAD_SNAPSHOT,
            .open = open_dual,
            .close = free,
        },
        .map = map,
    };
    return &api.base;
}
