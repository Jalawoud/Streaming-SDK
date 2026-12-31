// Functional checks for the versioned callbacks. No host symbol lookup,
// files or environment are needed. Every observation contributes to output.
#include "draw_provider.h"
#include "repair_provider.h"
#include "session_hooks.h"
#include <stdlib.h>
#include <string.h>
#include <math.h>

typedef struct { uint32_t seen, stage, presentations, outcomes; } State;
static void *start(const StreamingOpenV1 *info) {
    if (!info || info->window || info->width != 256 || info->height != 256) return NULL;
    return calloc(1, sizeof(State));
}
static void reset(void *p) { memset(p, 0, sizeof(State)); }
static void *repair_open(const StreamingOpenV1 *info) {
    const StreamingRepairOpenV1 *r = (const StreamingRepairOpenV1 *)info;
    if (info->size < sizeof(*r) || r->device || r->interval_tolerance_us != 500 ||
        !(info->flags & STREAMING_REPAIR_VULKAN_FSR)) return NULL;
    return start(info);
}
static int32_t repair(void *p, const StreamingRepairFrameV1 *f, uint32_t *rtp) {
    State *s = p;
    if (f->context || f->back || f->target || f->user || f->draw_next ||
        f->next || f->next_yuv || f->yuv || !f->frame || !f->schedule ||
        f->frame->capture_host_us != 8877 || f->frame->modeled_lead_us != 123 ||
        f->schedule->decoded_us != f->now_us - 100 || f->schedule->refresh_us != 8000)
        return -1;
#ifdef _WIN32
    const StreamingDxgiRepairFrameV1 *dx = (const StreamingDxgiRepairFrameV1 *)f;
    if (f->size != sizeof(*dx) || dx->overlap_us != 17) return -1;
#else
    const StreamingAdaptiveRepairFrameV1 *a = (const StreamingAdaptiveRepairFrameV1 *)f;
    if (f->size < sizeof(*a) || !a->base.base.wayland.adaptive || a->base.overlap_us != 17 ||
        a->base.gpu_decode_us != 101 || a->base.gpu_draw_us != 102 ||
        a->base.handoff_us != 103 || !a->base.earliest_us ||
        !!a->base.base.stall != (f->epoch == 1))
        return -1;
    if (a->observe_only) return s->seen == 2 ? 0 : -1;
    *a->base.earliest_us = f->now_us + 500;
#endif
    f->schedule->source_period_us = 16667;
    f->schedule->target_us = f->now_us + (f->id == 4 ? 40000 : 2000);
    if (!s->seen++) return 0;
    *rtp = f->frame->tags[1] - 375;
    ((StreamingVulkanRepairScheduleV1 *)f->schedule)->fraction = f->id == 5 ? NAN : 0.75f;
#ifndef _WIN32
    if (a->base.base.stall) {
        a->base.base.stall->wait_us = 7000;
        a->base.base.stall->fraction = 1.125f;
    }
#endif
    return 1;
}
static int32_t filter(void *p, uint8_t *bytes, size_t n, const StreamingFrameMeta *m) {
    if (!n || !m) return -1;
#ifdef STREAMING_FAILURE_FIXTURE
    if (m->tags[0] == UINT32_MAX) _Exit(42);
    if (m->tags[0] == 101) return 0;
    if (m->tags[0] == 102) { bytes[n/2] ^= 17; return 0; }
    if (m->tags[0] == 103) { bytes[n-1] ^= 61; return 0; }
    if (m->tags[0] == 105) { bytes[0] ^= 7; bytes[n/2] ^= 17; bytes[n-1] ^= 61; return 0; }
    if (m->tags[0] == 104) { memset(bytes, 42, n); return 0; }
#endif
    bytes[0] += 10 + ((State *)p)->seen;
    return 0;
}
static void viewport(void *p, StreamingViewportV1 *v) {
    (void)p;
    v->source[0] = 0.25f;
    v->source[2] = 0.75f;
}
static int32_t schedule(void *p, const StreamingFrameMeta *m, uint32_t interval, uint32_t *out, uint32_t capacity) {
    (void)p;
    if (capacity < 2 || !m || interval != 16666) return -1;
    out[0] = 1200;
    out[1] = m->tags[0] == 99 ? 700 : 7600;
    return 2;
}
static int32_t extra(void *p, uint8_t *data, size_t size, const StreamingFrameMeta *m, uint64_t now, uint32_t index) {
    if (!p || !m || !size || now != 900 || index > 1) return -1;
#ifdef STREAMING_FAILURE_FIXTURE
    if (m->tags[0] == 106) { data[0] ^= 63; return 0; }
#endif
    data[size - 1] = (uint8_t)(72 + index);
    return 1;
}
static void submitted(void *p, uint32_t generated, uint32_t accepted) {
    ((State *)p)->seen = generated + 2 * accepted;
}
static int32_t redraw(void *p, uint64_t now) { return ((State *)p)->seen == 3 && now == 1234; }

static void *source_open(const StreamingOpenV1 *info) {
    const StreamingDrawOpenV1 *draw = (const StreamingDrawOpenV1 *)info;
    if (!info || info->size < sizeof(*draw)) return NULL;
    if (draw->backend == STREAMING_DRAW_PIXELS) {
        if (draw->device) return NULL;
    } else if (!draw->device || (draw->backend != STREAMING_DRAW_OPENGL &&
                                 draw->backend != STREAMING_DRAW_D3D11)) {
        return NULL;
    }
    State *s = start(info);
    if (s) s->stage = draw->backend;
    return s;
}
static int32_t source(void *p, uint64_t now, StreamingSourceImageV1 *image) {
    static const uint8_t bgra[24] = {
        11, 22, 33, 255, 44, 55, 66, 255, 3, 3, 3, 3,
        77, 88, 99, 255, 31, 42, 53, 255, 4, 4, 4, 4
    };
    static const uint8_t rgba[24] = {
        33, 22, 11, 255, 66, 55, 44, 255, 3, 3, 3, 3,
        99, 88, 77, 255, 53, 42, 31, 255, 4, 4, 4, 4
    };
    if (!now) return 0;
    if (image->size < sizeof(*image)) return -1;
    // Preserve the actual open backend in the high word, including cache hits.
    const uint64_t id = ((uint64_t)((State *)p)->stage << 32) | (now + 42);
    *image = (StreamingSourceImageV1){sizeof(*image), 2, 2,
        now == 18 ? STREAMING_SOURCE_RGBA8 : STREAMING_SOURCE_BGRA8,
        12, now == 18 ? rgba : bgra, NULL, id};
    return 1;
}

static int32_t prepare(void *p, const uint8_t *data, size_t n) {
    State *s = p;
    if (n != 6 || memcmp(data, "review", 6)) return 0;
    s->seen |= 1;
    return 1;
}
static void connected(void *p, const uint8_t *data, size_t n) {
    if (n == 9 && !memcmp(data, "{\"app\":5}", 9)) ((State *)p)->seen |= 2;
}
static void arrival(void *p, const StreamingArrivalV1 *v, const uint8_t *data) {
    if (v->rtp != 10 || v->first_us != 15 || v->assembled_us != 16 || !v->idr ||
        v->rtt_ms != 2 || v->variance_ms != 7) return;
    if (v->frame == 4 && !data && v->bytes == 3) ((State *)p)->seen |= 4;
    if (v->frame == 5 && data && v->bytes == 3 && !memcmp(data, "x\0z", 3)) ((State *)p)->seen |= 8;
}
static void decoded(void *p, const StreamingDecodedV1 *v) {
    if (v->frame == 5 && v->rtp == 10 && v->submitted_us == 20 && v->output_us == 12345)
        ((State *)p)->seen |= 16;
}
static void presented(void *p, const StreamingPresentationV1 *v) {
    static const unsigned kinds[] = {STREAMING_SUBMISSION, STREAMING_DISPLAY,
        STREAMING_REFRESH, STREAMING_PRESENT_CALL, STREAMING_DISJOINT};
    State *s = p;
    if (v->kind >= 5 || v->kind != kinds[v->kind] || v->time_us != 98762u + v->kind ||
        v->id != UINT64_C(4294967303)) return;
    if (v->kind == STREAMING_SUBMISSION) {
        if (v->frame != 5 || v->rtp != 10 || v->accepted != 1 || v->observed_us) return;
    } else if (v->frame || v->rtp || v->accepted || v->observed_us != v->time_us + 90 ||
               v->present_refresh != 31 || v->sync_refresh != 33) return;
    if (s->presentations != ((1u << v->kind) - 1)) return;
    s->presentations |= 1u << v->kind;
    if (s->presentations == 31) s->seen |= 32;
}
static void block(void *p, const StreamingBlockV1 *v) {
    static const unsigned outcomes[] = {STREAMING_BLOCK_ABANDONED, STREAMING_BLOCK_COMPLETE,
        STREAMING_BLOCK_RECOVERED, STREAMING_BLOCK_PARTIAL};
    State *s = p;
    if (v->outcome >= 4 || v->outcome != outcomes[v->outcome] ||
        v->data != 19 || v->frame != 5u + v->outcome) return;
    s->outcomes |= 1u << v->outcome;
    if (s->outcomes == 15) s->seen |= 64;
}
static void clock_sample(void *p, const StreamingAudioClockV1 *v) {
    if (v->rate == 48000 && v->position == 65) ((State *)p)->seen |= 128;
}
static void counters(void *p, const StreamingCountersV1 *v) {
    if (v->datagrams == 804 && v->queue_depth == 3) ((State *)p)->seen |= 256;
}
static void gap(void *p, uint64_t count) {
    if (count == 49) ((State *)p)->seen |= 512;
}
static void message(void *p, uint32_t id, const uint8_t *data, size_t n) {
    if (id == 601 && n == 3 && !memcmp(data, "a\0b", n)) ((State *)p)->seen |= 1024;
}
static void result(void *p, uint32_t tag, int32_t accepted, const uint8_t *data, size_t n) {
    State *s = p;
    if (tag != s->stage + 10) return;
    if ((!s->stage && accepted && !n) ||
        (s->stage == 1 && accepted && n == 3 && !memcmp(data, "yes", n)) ||
        (s->stage == 2 && accepted && n == 4 && !memcmp(data, "here", n)) ||
        (s->stage == 3 && !accepted && !n)) ++s->stage;
}
static int32_t poll(void *p, uint64_t now, StreamingProposalV1 *v, uint8_t *bytes, uint32_t capacity) {
    State *s = p;
    if (s->seen != 2047 || !now || capacity < 4) return 0;
    v->tag = 10 + s->stage;
    v->length = 4;
    if (s->stage == 1 || s->stage == 2) {
        v->message = 0;
        memcpy(bytes, s->stage == 1 ? "call" : "menu", 4);
        return s->stage == 1 ? STREAMING_HOOK_REQUEST : STREAMING_HOOK_VIEWER;
    }
    v->message = s->stage == 3 ? 602 : 601;
    memcpy(bytes, s->stage == 4 ? "done" : "go\0!", 4);
    return STREAMING_HOOK_MESSAGE;
}
#define BASE(slot,type) .version=1, .size=sizeof(type), .contract=slot "/1", \
    .id="core." slot ".callbacks", .open=start, .reset=reset, .close=free
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingRepairMediaV1 repair_api = {
        {.version=1, .size=sizeof(repair_api), .contract="video-repair/1", .id="core.video-repair.callbacks",
         .open=repair_open, .close=free, .reset=reset,
         .capabilities=STREAMING_REPAIR_VULKAN_FSR | STREAMING_REPAIR_DEADLINE_SWAP}, repair};
    static const StreamingVideoLayerV2 layers = {
        {BASE("video-filter",StreamingVideoLayerV2), .filter=filter, .capabilities=STREAMING_ROLE_V2},
        viewport, schedule, extra, submitted, NULL};
    static const StreamingVideoLayerV2 idle = {
        {.version=1, .size=sizeof(idle), .contract="video-filter/1", .id="core.video-filter.idle",
         .open=start, .close=free, .reset=reset, .filter=filter, .capabilities=STREAMING_ROLE_V2},
        viewport, NULL, NULL, submitted, redraw};
    static const StreamingSourceMediaV1 source_api = {
        {.version=1, .size=sizeof(source_api), .contract="video-source/1",
         .id="core.video-source.callbacks", .open=source_open, .close=free}, source};
    static const StreamingSessionHooksExV1 hooks = {
        {{BASE("session-hooks",StreamingSessionHooksExV1), .capabilities=STREAMING_EXTENDED_FACTS},
         connected, block, arrival, decoded, presented, clock_sample, message, poll, result, gap},
        prepare, counters};
    if (!strcmp(contract, layers.base.contract)) {
#ifdef IDLE
        (void)layers;
        return &idle.base;
#else
        (void)idle;
        return &layers.base;
#endif
    }
    if (!strcmp(contract, source_api.base.contract)) return &source_api.base;
    if (!strcmp(contract, repair_api.base.contract)) return &repair_api.base;
    if (!strcmp(contract, hooks.hooks.base.contract)) return &hooks.hooks.base;
    return NULL;
}
