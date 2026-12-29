// Exercise real callbacks on the example policy without an installed plugin.
#define streaming_get_pacing_v1 example_get_pacing
#include "../../../examples/plugin-only/owner_pacing.c"
#undef streaming_get_pacing_v1

static unsigned sample(Policy *p, uint64_t now, StreamingGraphFrame *out, unsigned count) {
    if (!count) return 0;
    *out = (StreamingGraphFrame){.frame=p->last, .submitted_us=now, .producer_offset_us=-13};
    return 1;
}
static const void *picture(Policy *p, uint64_t now) {
    return now ? &p->last : NULL;
}
static int draw_picture(const void *image, const StreamingGraphCanvas *canvas) {
    canvas->label(canvas->ctx, "sample", (int)*(const uint64_t *)image, 12, 0);
    canvas->line(canvas->ctx, -1, 2, 3, 4, 0x123456, 2);
    return 1;
}
static StreamingCaptureClockReader active_reader;
static void set_reader(Policy *p, StreamingCaptureClockReader r) {
    (void)p;
    active_reader = r;
}
static void capture(Policy *p, uint64_t now, StreamingCaptureStats *out) {
    (void)p;
    StreamingCaptureClock clock;
    *out = (StreamingCaptureStats){0};
    if (active_reader && active_reader(now, &clock)) {
        out->median_us = now + clock.offset_us;
        out->uncertainty_us = clock.uncertainty_us;
        out->eligible = clock.generation;
    }
}
static int window_stats(Policy *p, uint64_t now, StreamingCaptureStats *out, StreamingCaptureWindow *w) {
    capture(p, now, out);
    *w = (StreamingCaptureWindow){1,2,3,4};
    return 1;
}
static void hud(Policy *p, uint64_t now, StreamingPolicyStats *out, char *text, size_t size) {
    *out = (StreamingPolicyStats){.applied_us=p->last, .samples=now};
    if (now == 13) memset(text, '!', size); // invalid, no terminator
    else snprintf(text, size, "Sample %" PRIu64, now);
}
static void effective(Policy *p, StreamingPolicyStats *out) {
    (void)p;
    out->extra_us = 50;
}
static int pacing_score(Policy *p, uint64_t now, StreamingPacingScore *out) {
    (void)p;
    *out = (StreamingPacingScore){.eligible=2,.failed=1,.history_us=now};
    return now != 0;
}
static void repaint(Policy *p, StreamingRepaintStats *out) {
    (void)p;
    *out = (StreamingRepaintStats){3,1,-6,2};
}
static uint64_t proposal(Policy *p, const StreamingFrameMeta *f, uint64_t d, uint64_t n,
                         int *latched, const StreamingTimingProposalV1 *offer) {
    (void)f; (void)d; (void)n;
    *latched = 1;
    return p->last = offer->target_us;
}
static void gpu(Policy *p, uint64_t d, uint64_t draw, uint64_t observed) {
    (void)observed;
    p->last = d + draw;
}
static uint64_t horizon(Policy *p, uint64_t now) { return p->last + now; }
static int repair(Policy *p) { return p->last != 0; }
STREAMING_MEDIA_EXPORT int32_t streaming_configure_pacing_v1(const StreamingSettingV1 *settings) {
    const char *lead = streaming_setting(settings, "lead_us");
    if (!lead) return -1;
    delay_us = strtoull(lead, NULL, 10);
    return 0;
}
static int32_t apply_setting(Policy *p, const char *key, const char *value) {
    if (strcmp(key, "lead_us") != 0) return 0;
    p->lead = strtoull(value, NULL, 10);
    return 1;
}
static int32_t detail(Policy *p, StreamingPacingDetailV1 *out) {
    *out = (StreamingPacingDetailV1){.id=17, .submitted_us=p->last, .flags=STREAMING_DETAIL_PACED,
                                    .correction_us=-450, .buffer_us=(uint32_t)p->lead};
    return 1;
}
static void ready(Policy *p, uint64_t id, uint64_t d, uint64_t r, uint64_t lead, uint64_t observed) {
    (void)id; (void)lead; (void)observed;
    p->last = r - d;
}
STREAMING_MEDIA_EXPORT const StreamingPacingV1 *streaming_get_pacing_v1(void) {
    static StreamingPacingV1 extended;
    extended = *example_get_pacing();
    extended.points = sample;
    extended.capture_graph = picture;
    extended.draw_graph = draw_picture;
    extended.capture_reader = set_reader;
    extended.capture_stats = capture;
    extended.capture_stats_with_window = window_stats;
    extended.snapshot = hud;
    extended.effective_plan = effective;
    extended.score = pacing_score;
    extended.repaint_stats = repaint;
    extended.plan_with_proposal = proposal;
    extended.gpu_service = gpu;
    extended.queue_horizon = horizon;
    extended.repair_needed = repair;
    extended.timed_ready = ready;
    extended.intended_interval = slot;
    extended.detail = detail;
    extended.apply_setting = apply_setting;
    return &extended;
}
