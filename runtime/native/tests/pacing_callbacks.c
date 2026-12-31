// A standalone non-stock pacing policy. Only the public provider headers
// are used. The test driver observes every notification through the stats.
#include "pacing_provider.h"
#include "provider_settings.h"
#include "plugin_api.h"
#include "provider_helpers.h"

const StreamingPacingV1 *streaming_get_pacing_v1(void);
#include <string.h>

struct Policy {
    uint32_t events, intervals;
    int open;
    int display;
    StreamingCaptureClockReader reader;
};
static Policy state;
void streaming_pacing_display_v1(Policy *p, const StreamingPacingDisplayV1 *d) {
    p->display = p == &state && p->open && d->size == sizeof(*d) &&
        d->nominal_hz == 120 && (d->flags & STREAMING_DISPLAY_ADAPTIVE) &&
        !(d->flags & STREAMING_DISPLAY_VRR_ACTIVE && !(d->flags & STREAMING_DISPLAY_VRR_KNOWN));
}
static uint32_t closes;
static int width;
static uint64_t (*clock_us)(void);
static uint64_t bound_at;

int32_t streaming_bind_apis_v1(const char *role, const StreamingCoreV1 *core,
                              const StreamingImportV1 *entries, uint32_t count) {
    (void)entries;
    if (!core || core->version != 1 || core->size < sizeof(*core) || !core->frame_clock_us ||
        !role || strcmp(role, "video-pacing/1") || count) return -1;
    clock_us = core->frame_clock_us;
    bound_at = clock_us();
    return 0;
}

int streaming_configure_pacing_v1(const StreamingSettingV1 *settings) {
    const char *v = streaming_setting(settings, "graph_line_width");
    return (width = v && !strcmp(v, "2") ? 2 : 0) ? 0 : -1;
}
static Policy *start(int fps, int refresh, int adaptive, int scheduled, int vsync,
                     int opts, const int32_t *settings) {
    const int required = STREAMING_FIXED_PACING | STREAMING_FIXED_ONE_PENDING |
        STREAMING_ACCEPTS_DXGI_PRESENT_WINDOW | STREAMING_ACCEPTS_CAPTURE_BOUNDS |
        STREAMING_FIXED_BUFFER_TIME;
    if (!clock_us || clock_us() < bound_at || !width || state.open ||
        fps != 60 || refresh != 120 || !adaptive || !scheduled ||
        vsync || opts != required || !settings || settings[0] != 6 || settings[5] != 1) return NULL;
    state = (Policy){.open=1};
    if (!fixture_helpers(streaming_get_pacing_v1(), &state)) {
        state.open = 0;
        return NULL;
    }
    return &state;
}
static void finish(Policy *p) {
    if (p == &state && p->open) { p->open = 0; ++closes; }
}
static void reset(Policy *p) { p->events = 1; }
static void prepared(Policy *p, uint64_t a, uint64_t b) {
    if (a == 97 && b == 98) p->events |= 2;
}
static void commit(Policy *p, uint64_t id, uint64_t submitted, int ok, int latch, uint64_t scheduled) {
    StreamingCaptureClock sample;
    if (id == 9 && submitted == 101 && ok && latch && scheduled == 107 && p->reader &&
        p->reader(43, &sample) && sample.offset_us == -43 && sample.generation == 5)
        p->events |= 4;
}
static void feedback(Policy *p, uint64_t id, uint64_t qpc, uint32_t r, uint32_t count, uint64_t now) {
    if (id == 9 && qpc == 109 && r == 7 && count == 8 && now == 110) p->events |= 8;
}
static void displayed(Policy *p, uint64_t id, uint64_t qpc, uint64_t now) {
    if (id == 9 && qpc == 109 && now == 111) p->events |= 16;
}
static void disjoint(Policy *p) { p->events |= 32; }
static void service(Policy *p, uint64_t a, uint64_t b, uint64_t n) {
    if (a == 21 && b == 22 && n == 23) p->events |= 64;
}
static void ready(Policy *p, uint64_t id, uint64_t d, uint64_t r, uint64_t l, uint64_t n) {
    if (id == 9 && d == 41 && r == 42 && l == 43 && n == 44) p->events |= 128;
}
static void set_reader(Policy *p, StreamingCaptureClockReader reader) { p->reader = reader; }
static void stats(Policy *p, uint64_t now, StreamingCaptureStats *s) {
    StreamingCaptureClock sample;
    if (p->reader && p->reader(0, &sample) && sample.offset_us == 0 &&
        sample.uncertainty_us == 4 && sample.generation == 5) {
        *s = (StreamingCaptureStats){now, 999, 4, 52, 50, STREAMING_CAPTURE_DISPLAY, 0};
        if (now >= 201 && now <= 208) {
            static const uint32_t endpoints[] = {
                STREAMING_CAPTURE_SUBMIT, STREAMING_CAPTURE_DISPLAY,
                STREAMING_CAPTURE_REFRESH_ESTIMATE, STREAMING_CAPTURE_PRESENT_WINDOW,
                STREAMING_CAPTURE_BOUNDED_REFRESH, STREAMING_CAPTURE_MODELED_SUBMIT,
                STREAMING_CAPTURE_MODELED_PRESENT, STREAMING_CAPTURE_MODELED_RENDER
            };
            s->endpoint = endpoints[now - 201];
            if (s->endpoint == STREAMING_CAPTURE_SUBMIT ||
                s->endpoint == STREAMING_CAPTURE_MODELED_SUBMIT) s->displayed = 0;
            s->p95_us = 3 * now;
        }
    }
}
static int windowed(Policy *p, uint64_t now, StreamingCaptureStats *s, StreamingCaptureWindow *w) {
    if (!w) return 0;
    stats(p, now, s);
    *w = (StreamingCaptureWindow){now-1, now+1, 995, 1003};
    s->endpoint = STREAMING_CAPTURE_PRESENT_WINDOW;
    return 1;
}
static uint64_t plan(Policy *p, const StreamingFrameMeta *f, uint64_t d, uint64_t now, int *latched) {
    if (!p->open || !f || f->tags[1] != 500 || f->capture_host_us != 43 || d != 90) return 0;
    *latched = 1;
    return now + 7;
}
static uint64_t proposal(Policy *p, const StreamingFrameMeta *f, uint64_t d, uint64_t now, int *l,
                         const StreamingTimingProposalV1 *t) {
    if (!t || t->size != sizeof(*t) || !plan(p, f, d, now, l)) return 0;
    if (t->flags == STREAMING_TIMING_RECONSTRUCTED)
        return t->intended_rtp == 0 ? now + 9 : now + t->intended_rtp;
    return t->flags == STREAMING_TIMING_CADENCE && t->source_period_us == 16667 ? t->target_us : 0;
}
static uint64_t horizon(Policy *p, uint64_t now) { return p->open ? now + 7 : 0; }
static uint64_t slot(Policy *p) { return p->open ? 117 : 0; }
static uint64_t interval(Policy *p) { ++p->intervals; return 16667; }
static int repair(Policy *p) { return p->open; }
static int32_t detail(Policy *p, StreamingPacingDetailV1 *out) {
    if (!(p->events & 4)) return 0;
    *out = (StreamingPacingDetailV1){.id=9,.submitted_us=101,.rtp=500,
        .flags=STREAMING_DETAIL_ACTIVE | STREAMING_DETAIL_VSYNC | STREAMING_DETAIL_VRR |
               STREAMING_DETAIL_POSSIBLE | STREAMING_DETAIL_PACED | STREAMING_DETAIL_REANCHORED |
               STREAMING_DETAIL_VBLANK | STREAMING_DETAIL_PLANNED | STREAMING_DETAIL_JERK |
               STREAMING_DETAIL_QUEUE,
        .queue_us=11,.drawing_us=12,.buffer_us=13,.lateness_us=14,.lead_us=15,.host_jerk_us=16,
        .correction_us=-47,.vblank_wait_us=18,.trim_us=-19,.error_us=-20};
    return 1;
}
static int32_t apply(Policy *p, const char *key, const char *value) {
    if (!p->open || strcmp(key, "graph_line_width") || strcmp(value, "3")) return 0;
    width = 3;
    return 1;
}
static void snapshot(Policy *p, uint64_t now, StreamingPolicyStats *out, char *text, size_t n) {
    *out = (StreamingPolicyStats){.samples=p->events,.target_us=now,.present_intervals=p->intervals,
        .active=1,.goal_ppm=995000,.quality_ppm=999000,.coverage_frames=closes};
    if (text && n >= 7) memcpy(text, "policy", 7);
    if (now == 116) out->samples = p->display;
}
static void effective(Policy *p, StreamingPolicyStats *out) {
    if (p->open) { out->applied_us = 34; out->extra_us = 19; }
}
static void repaint(Policy *p, StreamingRepaintStats *out) {
    if (p->open) *out = (StreamingRepaintStats){100, 3, -41, 2};
}
static int score(Policy *p, uint64_t now, StreamingPacingScore *out) {
    *out = (StreamingPacingScore){.eligible=100,.failed=2,.window_us=now,.display=1};
    return p->open;
}
static unsigned points(Policy *p, uint64_t now, StreamingGraphFrame *out, unsigned capacity) {
    if (!p->open || capacity != 2) return 0;
    out[0] = (StreamingGraphFrame){.frame=9,.submitted_us=now,.network_offset_us=-91,.valid=7};
    out[1] = (StreamingGraphFrame){.frame=10,.display_interval_us=17001,.valid=15,.display_kind=1};
    return 2;
}
static const void *graph(Policy *p, uint64_t now) { return now == 115 ? p : NULL; }
static int draw(const void *picture, const StreamingGraphCanvas *canvas) {
    if (picture != &state) return 0;
    canvas->label(canvas->ctx, "motion 99.9%", 15, 24, 0x112233);
    canvas->line(canvas->ctx, 11, 21, 31, 41, 0x123456, width);
    return 542;
}

const StreamingPacingV1 *streaming_get_pacing_v1(void) {
    static const StreamingPacingV1 table = {
        1, sizeof(table), start, finish, reset, plan, prepared, commit, feedback, displayed,
        disjoint, set_reader, stats, snapshot, points, graph, draw, windowed, proposal,
        service, horizon, repaint, repair, effective, score, ready, interval, slot, detail, apply
    };
    return &table;
}
