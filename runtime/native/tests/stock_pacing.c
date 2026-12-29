// Feed the same original frames through the stock object code in a native
// module and the embedded SDK worker. Only this test consumer enters both.
#include "pacing_provider.h"
#include "provider_settings.h"
#include <string.h>
#ifdef _WIN32
#define STREAMING_REPAIR_BROKER 1
#include "../../../modules/client/core-repair/controller.h"
#else
#include "playout_types.h"
#endif

typedef void *(*Resolve)(void *, const char *);
#define CHECK(test) do { if (!(test)) return __LINE__; } while (0)
#define LOAD(type, fn, key) \
    type fn; do { \
        void *symbol = resolve(module, key); \
        CHECK(symbol && sizeof(fn) == sizeof(symbol)); \
        memcpy(&fn, &symbol, sizeof(fn)); \
    } while (0)

#ifdef _WIN32
typedef int (*Panel)(const StreamingPacingV1 *, Policy *, uint64_t, char *, size_t, int,
                     StreamingDxgiPanel *);

// Exercise DXGI's policy batching without any graphics resources. These
// callbacks belong to the trusted test runner, never to a provider. Only
// two embedded policies can share the stock worker and batch their plans.
typedef struct {
    void *(*start)(const char *, const void *);
    int (*call)(void *, const void *, size_t, void *, size_t);
    void (*stop)(void *);
    void (*bind)(StreamingDxgiBatch *, const StreamingPacingV1 *, Policy *);
    uint32_t expect_pairing;
} Calls;
static const Calls *bridge;
int streaming_sdk_call(void *w, const void *in, size_t len, void *out, size_t cap) {
    return bridge->call(w, in, len, out, cap);
}
void streaming_sdk_stop(void *w) {
    bridge->stop(w);
}
enum { BATCH_FRAMES = 144 };
typedef struct {
    RepairDecision decision;
    uint64_t target, slot;
    uint32_t period;
    int latch;
} Observation;
static int batch_run(const StreamingPacingV1 *api, Policy *p, RepairControl *control,
                     int combined, Observation *reference, unsigned *counts) {
    RepairRequest hello = {.abi = REPAIR_WIRE_V1};
    RepairDecision reply = {0};
    CHECK(!streaming_sdk_call(control->worker, &hello, sizeof(hello), &reply, sizeof(reply)));
    CHECK(reply.abi == REPAIR_WIRE_V1 && !reply.serial);
    StreamingDxgiBatch unrelated = {0};
    StreamingPacingV1 copy = *api;
    bridge->bind(&unrelated, &copy, p);
    bridge->bind(&unrelated, api, NULL);
    CHECK(!unrelated.run);
    uint64_t previous = 0;
    unsigned proposals = 0, repairs = 0, paired = 0;
    for (unsigned i = 1; i <= BATCH_FRAMES; i++) {
        uint64_t now = 2000000 + i * 1000000ULL / 120;
        StreamingFrameMeta frame = {
            .tags = {i, UINT32_MAX - 12000 + i * 750 + (i % 2 ? 80 : 0), 1, 0},
            .receive_us = now - 600, .reassembled_us = now - 400, .decode_submit_us = now - 300,
            .lost_packets = i == 58, .capture_host_us = now - 1000
        };
        StreamingRepairScheduleV1 schedule = {now - 100, 6944, 0, 0};
        StreamingDxgiDeadline deadline = {0};
        StreamingDxgiBatch batch = {
            .input.base = {
                .size = sizeof(StreamingDxgiRepairFrameV1), .epoch = 1 + (i >= 95), .id = i,
                .frame = &frame, .previous_target_us = previous, .now_us = now + 130,
                .schedule = &schedule
            },
            .decoded = now - 100, .now = now, .refresh = 6944, .deadline = &deadline
        };
        if (i == 35 || i == 95) {
            reset_control(control);
            api->reset(p);
        }
        if (combined) {
            bridge->bind(&batch, api, p);
            CHECK(batch.run && batch.input.base.size == sizeof(batch));
        }
        int ready = i != 1 && i != 95;
        Observation got = {0};
        CHECK(decide(control, &batch.input.base, 500, 1920, 1080,
                     ready ? REPAIR_DXGI_READY : REPAIR_DXGI_NEW, &got.decision));
        // A fallback cannot satisfy the embedded assertion. Independently
        // selected replacements must never combine two role handles.
        CHECK(deadline.planned == (combined && ready && bridge->expect_pairing));
        int repair = !!(got.decision.flags & RUN_REPAIR);
        got.target = streaming_dxgi_finish_plan(api, p, &batch, repair, got.decision.phase,
                                                &got.latch, &schedule);
        got.slot = api->timed_slot(p);
        got.period = schedule.source_period_us;
        previous = got.decision.target ? got.decision.target : now + 1000;
        proposals += !!got.period;
        repairs += repair;
        paired += !!deadline.planned;
        api->prepared(p, now - 100, now + 160);
        api->commit(p, i, now + 200, 1, got.latch, got.target);
        api->displayed(p, i, now + 350, now + 400);
        if (combined) {
            const Observation *ref = &reference[i - 1];
            CHECK(!memcmp(&got.decision, &ref->decision, sizeof(got.decision)));
            CHECK(got.target == ref->target && got.slot == ref->slot);
            CHECK(got.latch == ref->latch && got.period == ref->period);
        } else reference[i - 1] = got;
    }
    CHECK(proposals && repairs);
    counts[0] = paired;
    counts[1] = proposals;
    counts[2] = repairs;
    return 0;
}
int exercise_stock_batch(void *module, Resolve resolve, const Calls *ops, const void *path,
                         unsigned *counts) {
    LOAD(StreamingGetPacingV1, query, "streaming_get_pacing_v1");
    const StreamingPacingV1 *api = query();
    const int32_t settings[] = {1, 1000, 9950, 120, 500, 1};
    Observation reference[BATCH_FRAMES] = {0};
    bridge = ops;
    int rc = 0;
    for (int combined = 0; !rc && combined < 2; combined++) {
        Policy *p = api->open(120, 144, 1, 1, 1, 0, settings);
        RepairControl control = {.worker = ops->start("core.video-repair.fsr3", path)};
        rc = p && control.worker ? batch_run(api, p, &control, combined, reference, counts) : __LINE__;
        close_control(&control);
        if (p) api->close(p);
    }
    bridge = NULL;
    return rc;
}
#else
typedef void *Panel;
static int playout(void *module, Resolve resolve, uint64_t *out) {
    LOAD(StreamingDeadlineV1, deadline, "streaming_vrr_deadline_v1");
    LOAD(StreamingPlayoutV1, v1, "streaming_vrr_playout_v1");
    LOAD(StreamingPlayoutV2, v2, "streaming_vrr_playout_v2");
    LOAD(StreamingPlayoutV3, v3, "streaming_vrr_playout_v3");
    LOAD(StreamingPlayoutV4, v4, "streaming_vrr_playout_v4");
    LOAD(StreamingPlayoutV5, v5, "streaming_vrr_playout_v5");
    LOAD(StreamingPlayoutV6, v6, "streaming_vrr_playout_v6");
    LOAD(StreamingPlayoutV6, smooth, "streaming_vrr_playout_v6_smooth");
    StreamingPlayout cursor = {0};
    StreamingFifoClock fifo = {0}, buffered = {0};
    StreamingFifoBuffer buffer = {0};
    StreamingAdaptiveFifo c[4] = {0};
    StreamingFifoControl control[3] = {0};
    const StreamingFifoWindow window = {
        .limit = 39000, .header = 200, .refresh = 8333, .tolerance = 500,
        .goal = 9950, .base_limit = 39000
    };
    for (unsigned i = 0; i < 12; ++i) {
        uint64_t now = 2000000 + i * 16667;
        const StreamingWholeTiming timing = {
            .next = { i+1, 0xffffe000u + i*1500u, 0, 1 },
            .receive = now-1000, .assembled = now-200,
            .handoff = now-14000, .reserve = 3800, .period = 16667
        };
        out[0] = deadline(&timing, STREAMING_SLOT_PREVIEW, now, now, 16667, 8333, 500);
        out[1] = v1(&cursor, &timing, now);
        out[2] = v2(&fifo, &timing, now, 3600);
        out[3] = v3(&buffered, &buffer, &timing, now, 3600, 700, 8333, 500);
        out[4] = v4(&c[0], &timing, now, 39000, 8333, 500);
        out[5] = v5(&c[1], &control[0], &timing, &window, now);
        out[6] = v6(&c[2], &control[1], &timing, &window, now, 4500);
        out[7] = smooth(&c[3], &control[2], &timing, &window, now, 5200);
        CHECK(out[0] == now + 2667);
        for (unsigned n = 1; n <= 7; ++n) CHECK(out[n] && out[n] < now + window.limit);
        CHECK(cursor.source.seq == i+1 && c[3].source.rtp == timing.next.rtp);
        out += 8;
    }
    return 0;
}
#endif

typedef struct {
    unsigned score, count, lines, width;
} Plot;

static void label(void *context, const char *text, int x, int y, uint32_t color) {
    (void)x; (void)y; (void)color;
    Plot *p = context;
    ++p->count;
    if (strstr(text, "Smoothness: ") && strstr(text, "Goal: 99.50%")) ++p->score;
}
static void line(void *context, int x, int y, int x2, int y2, uint32_t color, int width) {
    (void)x; (void)y; (void)x2; (void)y2; (void)color;
    Plot *p = context;
    ++p->lines;
    if (width > 0 && (unsigned)width > p->width) p->width = (unsigned)width;
}
static int clock_sample(uint64_t host, StreamingCaptureClock *sample) {
    (void)host;
    *sample = (StreamingCaptureClock){0, 4, 1};
    return 1;
}

enum { FRAMES = 240 };
static int session(const StreamingPacingV1 *api, Policy *p, Panel panel, uint64_t *out) {
    api->capture_reader(p, clock_sample);
    uint64_t now = 0, peak_intervals = 0;
    unsigned plans = 0;
    for (unsigned i = 0; i < FRAMES; ++i) {
        const uint64_t arrive = 2000000 + i*1000000/60 + (i%7 ? 0 : 5500);
        StreamingFrameMeta meta = {
            .tags = {i, 0xffff0000u + 1500*i, 1, 0},
            .capture_host_us = arrive - 1900, .receive_us = arrive - 300,
            .reassembled_us = arrive, .decode_submit_us = arrive + 100
        };
        int latch = 0;
        now = arrive + 1200;
        // Enable the ordinary-plan comparator before observing the plan.
        (void)api->repair_needed(p);
        const uint64_t target = api->plan(p, &meta, now, now + 10, &latch);
        if (target) ++plans;
        out[0] = target;
        out[1] = api->timed_slot(p);
        api->prepared(p, now + 10, now + 100);
        api->commit(p, i+1, now + 200, 1, latch, target);
        out[2] = api->intended_interval(p);
        out[3] = api->queue_horizon(p, now + 210);
        const uint64_t display = target > now + 220 ? target : now + 220;
        api->displayed(p, i+1, display, display + 50);
        now = display + 100;
        if (i % 10 == 0) {
            StreamingPolicyStats observations = {0};
            api->snapshot(p, now, &observations, NULL, 0);
            if (observations.present_intervals > peak_intervals)
                peak_intervals = observations.present_intervals;
        }
        out += 4;
    }
    CHECK(plans > FRAMES / 2);
    StreamingPolicyStats effective = {.applied_us=UINT64_MAX};
    api->effective_plan(p, &effective);
    CHECK(effective.applied_us != UINT64_MAX);
    StreamingRepaintStats repaint = {0};
    api->repaint_stats(p, &repaint);
    CHECK(repaint.submitted == FRAMES && repaint.score_valid == 2);
    StreamingPacingScore score = {0};
    CHECK(api->score(p, now, &score) && score.display && score.eligible > FRAMES / 2);
    StreamingGraphFrame history[8] = {0};
    CHECK(api->points(p, now, history, 8) == 8 && history[7].frame == FRAMES &&
          history[7].display_interval_us);
    StreamingPolicyStats counters = {0};
    api->snapshot(p, now, &counters, NULL, 0);
    CHECK(counters.goal_ppm == 995000 && counters.evaluated_us && peak_intervals);
    StreamingPolicyStats stats = {0};
    StreamingCaptureStats capture = {0};
    char text[1024] = {0};
    const void *picture = NULL;
#ifdef _WIN32
    if (panel) {
        StreamingDxgiPanel result = {0};
        CHECK(panel(api, p, now, text, sizeof(text), 1, &result));
        stats = result.stats;
        capture = result.capture;
        picture = result.picture;
    } else
#else
    (void)panel;
#endif
    {
        api->snapshot(p, now, &stats, text, sizeof(text));
        api->capture_stats(p, now, &capture);
        picture = api->capture_graph(p, now);
    }
    CHECK(text[0] && picture && stats.evaluated_us == counters.evaluated_us);
    CHECK(capture.endpoint == STREAMING_CAPTURE_DISPLAY && capture.median_us && capture.displayed);
    Plot plot = {0};
    const StreamingGraphCanvas canvas = {&plot, label, line};
    CHECK(api->draw_graph(picture, &canvas) == 582);
    CHECK(plot.score && plot.lines && plot.width == 4);
    const uint64_t fields[] = {
        plans, effective.applied_us, effective.extra_us, repaint.submitted, repaint.score_valid,
        score.eligible, score.failed, score.worst_us, counters.goal_ppm, counters.evaluated_us,
        peak_intervals, history[7].display_interval_us, capture.median_us, capture.displayed,
        plot.count, plot.lines, plot.width, stats.quality_ppm
    };
    memcpy(out, fields, sizeof(fields));
    api->disjoint(p);
    api->reset(p);
    api->snapshot(p, now, &counters, NULL, 0);
    CHECK(!counters.active && !api->points(p, now, history, 8));
    return 0;
}

// Four completed GPU workloads longer than a frame exhaust the controller's
// scheduled recovery headroom. Remove the observations and it permits a
// bounded delay again. No GPU or real output clock is needed for this input.
static int recovery(const StreamingPacingV1 *api) {
    const int32_t settings[] = {1,1000,9950,120,500,1};
    for (int stressed = 0; stressed <= 1; ++stressed) {
        Policy *p = api->open(116, 120, 1, 1, 1, 0, settings);
        CHECK(p);
        unsigned recovered = 0;
        for (unsigned i = 1; i <= 40; ++i) {
            uint64_t ready = 2000000 + i*1000000/116 + (i%7 ? 0 : 1500);
            StreamingFrameMeta meta = {
                .tags={i,i*90000/116,1,0}, .receive_us=ready-1500,
                .reassembled_us=ready-1200, .decode_submit_us=ready-1000
            };
            if (stressed) api->gpu_service(p, 9400, 500, ready);
            int latch = 0;
            uint64_t target = api->plan(p, &meta, ready, ready+10, &latch);
            api->prepared(p, ready+10, ready+100);
            api->commit(p, i, ready+200, 1, latch, target);
            uint64_t horizon = api->queue_horizon(p, ready+210);
            if (i >= 8 && horizon) ++recovered;
            uint64_t flip = target > ready+220 ? target : ready+220;
            api->displayed(p, i, flip, flip+50);
        }
        api->close(p);
        CHECK(stressed ? recovered == 0 : recovered > 20);
    }
    return 0;
}

// Matched display events, one-sided present observations and modeled starts
// use different endpoints. Aging out the matched records retains only submit.
static int captures(const StreamingPacingV1 *api) {
    for (int mode = 0; mode < 4; ++mode) {
        const int scheduled = mode == 2;
        const int flags = mode == 3 ? 0 :
            STREAMING_ACCEPTS_DXGI_PRESENT_WINDOW | STREAMING_ACCEPTS_CAPTURE_BOUNDS;
        Policy *p = api->open(60, 120, 0, scheduled, mode != 1, flags, NULL);
        CHECK(p);
        api->capture_reader(p, clock_sample);
        for (int model = 0; model <= (mode != 3); ++model) {
            api->reset(p);
            const uint64_t base = 12000000;
            for (unsigned i = 0; i < 20; ++i) {
                uint64_t submit = base + i*20000, delay = 1000 + i*100;
                StreamingFrameMeta m = {.tags={i+1,i*1500,1,0}};
                if (model) {
                    m.receive_us = submit-1500;
                    m.modeled_lead_us = 3500;
                } else m.capture_host_us = submit-5000;
                int latch = 0;
                api->plan(p, &m, submit-100, submit-90, &latch);
                api->commit(p, i+1, submit, 1, latch, scheduled ? submit : 0);
                if (scheduled) api->displayed(p, i+1, submit+delay, submit+2*delay);
                else api->feedback(p, i+1, submit+delay, 7, 7, submit+2*delay);
            }
            StreamingCaptureStats stats = {0};
            api->capture_stats(p, base+400000, &stats);
            CHECK(stats.eligible == 20 && stats.displayed == 20 &&
                stats.median_us == 6900 && stats.p95_us == 7800);
            const unsigned kind[] = {STREAMING_CAPTURE_BOUNDED_REFRESH,
                STREAMING_CAPTURE_PRESENT_WINDOW, STREAMING_CAPTURE_DISPLAY,
                STREAMING_CAPTURE_REFRESH_ESTIMATE};
            const unsigned endpoint = model ?
                (scheduled ? STREAMING_CAPTURE_MODELED_RENDER : STREAMING_CAPTURE_MODELED_PRESENT)
                : kind[mode];
            CHECK(stats.endpoint == endpoint);
            StreamingCaptureWindow bounds = {0};
            int bounded = api->capture_stats_with_window(p, base+400000, &stats, &bounds);
            CHECK(!!bounded == (!scheduled && !model));
            if (bounded && mode != 3) {
                CHECK(bounds.median_low_us == 4995 && bounds.median_high_us == 8805);
                CHECK(bounds.p95_low_us == 4995 && bounds.p95_high_us == 10605);
            }
            api->capture_stats(p, base+2400000, &stats);
            CHECK(stats.endpoint == (model ? STREAMING_CAPTURE_MODELED_SUBMIT : STREAMING_CAPTURE_SUBMIT));
        }
        api->close(p);
    }
    return 0;
}

int exercise_stock(void *module, Resolve resolve, Panel panel, uint64_t *out, size_t capacity) {
    CHECK(capacity >= 4 * FRAMES + 18 + 96);
    LOAD(StreamingGetPacingV1, query, "streaming_get_pacing_v1");
    LOAD(StreamingConfigurePacingV1, configure, "streaming_configure_pacing_v1");
    const StreamingSettingV1 invalid[] = {{"graph_line_width", "40"}, {0}};
    const StreamingSettingV1 width[] = {{"graph_line_width", "4"}, {0}};
    CHECK(configure(invalid) != 0 && configure(width) == 0);
    const StreamingPacingV1 *api = query();
    CHECK(streaming_pacing_compatible(api) && streaming_pacing_has_timed_slot(api));
    const int32_t settings[] = {1,1000,9950,120,500,1};
    Policy *p = api->open(60, 120, 1, 1, 1, 0, settings);
    CHECK(p);
    int rc = session(api, p, panel, out);
    api->close(p);
    if (!rc) rc = recovery(api);
    if (!rc) rc = captures(api);
    if (rc) return rc;
#ifndef _WIN32
    return playout(module, resolve, out + 4 * FRAMES + 18);
#else
    return 0;
#endif
}
