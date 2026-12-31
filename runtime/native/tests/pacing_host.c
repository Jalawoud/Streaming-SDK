// Trusted test consumer. Built separately from the independent policy so
// the isolated case never maps the provider into the client process.
#include "pacing_provider.h"
#include <string.h>

static int read_clock(uint64_t host, StreamingCaptureClock *out) {
    *out = (StreamingCaptureClock){-(int64_t)host, 4, 5};
    return 1;
}
static void label(void *ctx, const char *text, int x, int y, uint32_t color) {
    unsigned *step = ctx;
    if (!*step && !strcmp(text, "motion 99.9%") && x == 15 && y == 24 && color == 0x112233)
        *step = 1;
}
static void line(void *ctx, int x, int y, int xx, int yy, uint32_t color, int stroke) {
    unsigned *step = ctx;
    if (*step == 1 && x == 11 && y == 21 && xx == 31 && yy == 41 && color == 0x123456 && stroke == 3)
        *step = 2;
}
static int test_open(const StreamingPacingV1 *v, Policy *p) {
#define CHECK(condition) do { if (!(condition)) return __LINE__; } while (0)
    CHECK(p);
    v->reset(p);
    v->capture_reader(p, read_clock);
    StreamingCaptureStats s = {0};
    v->capture_stats(p, 96, &s);
    CHECK(s.endpoint == STREAMING_CAPTURE_DISPLAY && s.median_us == 96 && s.displayed == 50);
    for (uint32_t endpoint = 1; endpoint <= 8; ++endpoint) {
        const uint64_t stamp = 200 + endpoint;
        memset(&s, 0, sizeof(s));
        v->capture_stats(p, stamp, &s);
        CHECK(s.endpoint == endpoint && s.median_us == stamp && s.p95_us == stamp * 3 &&
            s.uncertainty_us == 4 && s.eligible == 52 &&
            s.displayed == (endpoint == 1 || endpoint == 6 ? 0 : 50));
    }
    StreamingCaptureWindow w = {0};
    CHECK(v->capture_stats_with_window(p, 97, &s, &w) == 1);
    CHECK(s.endpoint == STREAMING_CAPTURE_PRESENT_WINDOW && s.p95_us == 999 &&
        w.median_low_us == 96 && w.median_high_us == 98 && w.p95_high_us == 1003);
    StreamingFrameMeta frame = {.tags={9, 500, 1, 0},.capture_host_us=43};
    int latch = 0;
    CHECK(v->plan(p, &frame, 90, 100, &latch) == 107 && latch == 1);
    CHECK(v->timed_slot(p) == 117);
    v->prepared(p, 97, 98);
    v->commit(p, 9, 101, 1, 1, 107);
    CHECK(v->intended_interval(p) == 16667);
    CHECK(v->queue_horizon(p, 102) == 109);
    v->feedback(p, 9, 109, 7, 8, 110);
    v->displayed(p, 9, 109, 111);
    v->gpu_service(p, 21, 22, 23);
    v->timed_ready(p, 9, 41, 42, 43, 44);
    CHECK(v->repair_needed(p) == 1);
    const StreamingTimingProposalV1 proposed = {sizeof(proposed), 1, 144, 16667, 0};
    CHECK(v->plan_with_proposal(p, &frame, 90, 112, &latch, &proposed) == 144);
    StreamingPacingDetailV1 detail = {0};
    CHECK(v->detail(p, &detail) == 1 && detail.id == 9 && detail.submitted_us == 101 &&
        detail.rtp == 500 && detail.flags == 1023 && detail.queue_us == 11 && detail.drawing_us == 12 &&
        detail.buffer_us == 13 && detail.lateness_us == 14 && detail.lead_us == 15 &&
        detail.host_jerk_us == 16 && detail.correction_us == -47 && detail.vblank_wait_us == 18 &&
        detail.trim_us == -19 && detail.error_us == -20);
    StreamingTimingProposalV1 wrap = {sizeof(wrap), 2, 0, 0, 0};
    CHECK(v->plan_with_proposal(p, &frame, 90, 112, &latch, &wrap) == 121);
    wrap.intended_rtp = 17;
    CHECK(v->plan_with_proposal(p, &frame, 90, 112, &latch, &wrap) == 129);
    v->disjoint(p);
    // A preceding snapshot can supply both fields from cache. Check the
    // raw calls before the first snapshot as well as the batched readings.
    StreamingPolicyStats direct = {.samples=88};
    v->effective_plan(p, &direct);
    CHECK(direct.applied_us == 34 && direct.extra_us == 19 && direct.samples == 88);
    StreamingRepaintStats direct_repaint = {0};
    v->repaint_stats(p, &direct_repaint);
    CHECK(direct_repaint.gain_ppm == -41 && direct_repaint.score_valid == 2 &&
        direct_repaint.reconstructed == 3);
    StreamingPolicyStats stats = {0};
    char text[32] = {0};
    v->snapshot(p, 113, &stats, text, sizeof(text));
    CHECK(!strcmp(text, "policy") && stats.samples == 255 && stats.target_us == 113 &&
        stats.present_intervals == 1 && stats.goal_ppm == 995000 && stats.coverage_frames == 0);
    v->effective_plan(p, &stats);
    CHECK(stats.applied_us == 34 && stats.extra_us == 19 && stats.samples == 255);
    StreamingPacingScore score = {0};
    CHECK(v->score(p, 113, &score) && score.eligible == 100 && score.failed == 2 &&
        score.window_us == 113 && score.display == 1);
    StreamingRepaintStats repaint = {0};
    v->repaint_stats(p, &repaint);
    CHECK(repaint.gain_ppm == -41 && repaint.score_valid == 2 && repaint.reconstructed == 3);
    StreamingGraphFrame points[2] = {{0}};
    CHECK(v->points(p, 114, points, 2) == 2 && points[0].network_offset_us == -91 &&
        points[0].submitted_us == 114 && points[1].frame == 10 && points[1].display_interval_us == 17001);
    CHECK(v->apply_setting(p, "graph_line_width", "3") == 1);
    const void *picture = v->capture_graph(p, 115);
    CHECK(picture);
    unsigned drawn = 0;
    const StreamingGraphCanvas canvas = {&drawn, label, line};
    CHECK(v->draw_graph(picture, &canvas) == 542 && drawn == 2);
    v->capture_reader(p, NULL);
    return 0;
}

int exercise_pacing(const StreamingPacingV1 *v, int isolated) {
    CHECK(streaming_pacing_compatible(v) && streaming_pacing_has_apply_setting(v) &&
        streaming_pacing_has_detail(v) && streaming_pacing_has_timed_slot(v) &&
        streaming_pacing_has_capture_window(v) && streaming_pacing_has_recovery(v) &&
        streaming_pacing_has_repaint_stats(v) && streaming_pacing_has_proposal(v) &&
        streaming_pacing_has_timed_ready(v) && streaming_pacing_has_intended_interval(v) &&
        streaming_pacing_has_comparison(v) && v->effective_plan && v->score);
    int32_t settings[] = {6, 5, 4, 3, 2, 1};
    Policy *p = v->open(60, 120, 1, 1, 0, 61, settings);
    CHECK(p);
    int status = test_open(v, p);
    v->close(p);
    if (status) return status;
    p = v->open(60, 120, 1, 1, 0, 61, settings);
    CHECK(p);
    StreamingPolicyStats stats = {0};
    v->snapshot(p, 116, &stats, NULL, 0);
    v->close(p);
    CHECK(stats.coverage_frames == 1 && stats.samples == (uint64_t)isolated);
    return 0;
}

#ifdef _WIN32
#include "../../../modules/client/dxgi_planning.h"
typedef int (*Panel)(const StreamingPacingV1 *, Policy *, uint64_t, char *, size_t, int,
                     StreamingDxgiPanel *);
typedef void (*Bind)(StreamingDxgiBatch *, const StreamingPacingV1 *, Policy *);
static int panel_checks(const StreamingPacingV1 *v, Policy *p, Panel panel, Bind bind) {
    // An independent provider may serve the batched HUD query but must
    // never join the embedded stock repair process.
    StreamingDxgiBatch batch = {0};
    bind(&batch, v, p);
    CHECK(!batch.run && !batch.input.base.size);
    v->reset(p);
    v->capture_reader(p, read_clock);
    char text[128] = {0};
    StreamingDxgiPanel picture = {0}, timing = {0};
    CHECK(panel(v, p, 115, text, sizeof(text), 1, &picture) == 1);
    CHECK(picture.picture && !strcmp(text, "policy") && picture.stats.samples == 1 &&
          picture.stats.target_us == 115 && picture.stats.coverage_frames == 2);
    CHECK(picture.have_window == 1 && picture.capture.endpoint == STREAMING_CAPTURE_PRESENT_WINDOW &&
          picture.capture.p95_us == 999 && picture.window.median_low_us == 114 &&
          picture.window.median_high_us == 116);
    CHECK(panel(v, p, 116, NULL, 0, 0, &timing) == 1);
    CHECK(!timing.picture && !timing.have_window && timing.capture.endpoint == STREAMING_CAPTURE_DISPLAY &&
          timing.stats.target_us == 116);
    unsigned drawn = 0;
    const StreamingGraphCanvas canvas = {&drawn, label, line};
    CHECK(v->draw_graph(picture.picture, &canvas) == 542 && drawn == 2);
    v->capture_reader(p, NULL);
    return 0;
}
int exercise_independent_panel(const StreamingPacingV1 *v, Panel panel, Bind bind) {
    int32_t settings[] = {6, 5, 4, 3, 2, 1};
    Policy *p = v->open(60, 120, 1, 1, 0, 61, settings);
    CHECK(p);
    int rc = panel_checks(v, p, panel, bind);
    v->close(p);
    return rc;
}
#endif

#ifdef __linux__
#include "playout_types.h"
int exercise_playout(void *stack, void *(*lookup)(void *, const char *), int isolated) {
#define LOAD(type, fn, key) \
    type fn; do { \
        void *symbol = lookup(stack, key); \
        CHECK(symbol && sizeof(fn) == sizeof(symbol)); \
        memcpy(&fn, &symbol, sizeof(fn)); \
    } while (0)
    LOAD(StreamingDeadlineV1, deadline, "streaming_vrr_deadline_v1");
    LOAD(StreamingPlayoutV1, v1, "streaming_vrr_playout_v1");
    LOAD(StreamingPlayoutV2, v2, "streaming_vrr_playout_v2");
    LOAD(StreamingPlayoutV3, v3, "streaming_vrr_playout_v3");
    LOAD(StreamingPlayoutV4, v4, "streaming_vrr_playout_v4");
    LOAD(StreamingPlayoutV5, v5, "streaming_vrr_playout_v5");
    LOAD(StreamingPlayoutV6, v6, "streaming_vrr_playout_v6");
    LOAD(StreamingPlayoutV6, smooth, "streaming_vrr_playout_v6_smooth");
#undef LOAD
    StreamingPlayout cursor = {0};
    StreamingFifoClock fifo = {0}, buffered = {0};
    StreamingFifoBuffer buffer = {0};
    StreamingAdaptiveFifo c[4] = {0};
    StreamingFifoControl p[3] = {0};
    const StreamingFifoWindow w = {
        .limit = 39000, .header = 200, .refresh = 8333, .tolerance = 500,
        .goal = 9950, .base_limit = 39000
    };
    for (unsigned i = 1; i <= 12; ++i) {
        uint64_t now = 2000000 + i * 16667;
        const StreamingWholeTiming s = {
            .next = { i, 0xffffe000u + i*1500u, 0, 1 },
            .receive = now-1000, .assembled = now-200,
            .handoff = now-14000, .reserve = 3800, .period = 16667
        };
        CHECK(deadline(&s, STREAMING_SLOT_PREVIEW, now, now, 16667, 8333, 500) == now + 2667);
        CHECK(deadline(&s, STREAMING_SLOT_REAL, now, now, 1700, 8333, 500) == now + 1700);
        CHECK(deadline(&s, STREAMING_SLOT_RELEASE, now, now, 2000, 8333, 500) == now + 2000);
        // The broker discards a proposed release outside the permitted window.
        CHECK(deadline(&s, STREAMING_SLOT_RELEASE, now, now, 3000, 8333, 500) ==
              (isolated ? now : now + 3000));
        CHECK(v1(&cursor, &s, now) == now + 101 && cursor.remainder == i % 9);
        CHECK(v2(&fifo, &s, now, 3600) == now + 102 && fifo.room == 3600 && fifo.ticks == 1500 * i);
        CHECK(v3(&buffered, &buffer, &s, now, 3600, 700, 8333, 500) == now + 202 && buffer.offset == 100);
        CHECK(v4(&c[0], &s, now, 39000, 8333, 500) == now + 104 && c[0].age == 1104);
        CHECK(v5(&c[1], &p[0], &s, &w, now) == now + 105);
        CHECK(v6(&c[2], &p[1], &s, &w, now, 4500) == now + 3500);
        CHECK(smooth(&c[3], &p[2], &s, &w, now, 5200) == now + 4207);
        CHECK(p[1].count == i && p[2].scan == now + 4407 && c[3].source.rtp == s.next.rtp);
    }
    return 0;
}
#endif
