/* Controller assist. No SDL, device handles, persistent IDs or system calls.
 * The same table runs in an isolated worker and in a trusted application. */
#include "provider_extensions.h"
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint32_t token;
    int conserve;
} Player;
typedef struct { Player players[16]; } Assist;

static void *open_assist(const StreamingOpenV1 *info) {
    return info && info->size >= sizeof(*info) ? calloc(1, sizeof(Assist)) : NULL;
}

static int16_t aim(int16_t stick, float turn) {
    float result = (float)stick + turn * 128.0f;
    return result > 32767 ? 32767 : result < -32768 ? -32768 : (int16_t)result;
}

static int32_t map(void *ctx, const StreamingPadSnapshotV1 *in,
                   StreamingPadV1 *out, uint32_t count) {
    Assist *assist = ctx;
    if (count > 16) return -1;
    memset(assist, 0, sizeof(*assist));
    for (uint32_t i = 0; i < count; ++i) {
        const StreamingPadSnapshotV1 *p = &in[i];
        if (!p->token || p->slot >= 16) return -1;
        Player *player = &assist->players[p->slot];
        player->token = p->token;
        player->conserve = (p->capabilities & STREAMING_PAD_POWER) && p->battery_percent <= 10;
        StreamingPadV1 state = {p->buttons, p->lt, p->rt, p->lx, p->ly, p->rx, p->ry};
        /* Apply gyro aim only while holding the left trigger. */
        if ((p->motion & 2) && p->lt >= 128) {
            state.rx = aim(state.rx, p->sensor[1][1]);
            state.ry = aim(state.ry, p->sensor[1][0]);
        }
        /* Pressing the right half of the touch surface activates A. */
        if ((p->fingers[0] & 1) && p->contact[0][0][0] > 0.5f &&
            p->contact[0][0][2] >= 0.5f) state.buttons |= 0x1000;
        out[i] = state;
    }
    return 0;
}

static int32_t feedback_at(void *ctx, uint32_t token, uint8_t slot,
                           const StreamingFeedbackV1 *effect) {
    Assist *assist = ctx;
    if (slot >= 16 || !token || assist->players[slot].token != token) return 0;
    switch (effect->kind) {
    case STREAMING_MOTORS:
    case STREAMING_TRIGGERS:
    case STREAMING_LOCAL_MOTORS:
        return !assist->players[slot].conserve || !(effect->low | effect->high);
    case STREAMING_FEEDBACK_RESET:
    case STREAMING_MOTION_RATE:
        return 1;
    default:
        return 0;
    }
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingPadSnapshotSourceV1 api = {
        .base = {
            .version = STREAMING_MEDIA_ABI,
            .size = sizeof(StreamingPadSnapshotSourceV1),
            .id = "core.controller-source.assist",
            .contract = "controller-source/1",
            .capabilities = STREAMING_PAD_SNAPSHOT,
            .open = open_assist,
            .close = free,
        },
        .map = map,
        .feedback_at = feedback_at,
    };
    return &api.base;
}
