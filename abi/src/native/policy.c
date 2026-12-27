// Call the public table using its original header. No device, frame or graph
// pointer is represented by an integer in the wire protocol.
#include "pacing_provider.h"

Policy *streaming_policy_open(const M7PacingV1 *v, const int32_t args[12]) {
    if (!m7_pacing_compatible(v)) return NULL;
    return v->open(args[0], args[1], args[2], args[3], args[4], args[5], args+6);
}
void streaming_policy_close(const M7PacingV1 *v, Policy *p) {
    v->close(p);
}
// Every optional slot is bounded by the provider's declared table size.
#define POLICY_HAS(v, field) ((v)->size >= offsetof(M7PacingV1, field) + sizeof((v)->field) && (v)->field)
static void policy_stats(M7PolicyStats s, uint64_t out[18]) {
    out[0]=s.applied_us; out[1]=s.requested_us; out[2]=s.cap_us; out[3]=s.extra_us;
    out[4]=s.target_us; out[5]=s.samples; out[6]=s.coverage_frames;
    out[7]=s.coverage_misses; out[8]=s.coverage_window_us; out[9]=s.goal_ppm;
    out[10]=s.evaluated_us; out[11]=s.quality_ppm; out[12]=s.tolerance_us;
    out[13]=s.present_intervals; out[14]=s.present_hitches; out[15]=s.worst_added_us;
    out[16]=s.active; out[17]=s.evidence_valid;
}

void streaming_policy_snapshot(const M7PacingV1 *v, Policy *p, uint64_t now, int effective,
                               char *text, size_t capacity, uint64_t out[18]) {
    M7PolicyStats stats = {0};
    v->snapshot(p, now, &stats, text, capacity);
    if (effective) m7_pacing_effective_plan(v, p, &stats);
    policy_stats(stats, out);
}

int streaming_policy_effective(const M7PacingV1 *v, Policy *p, uint64_t values[18]) {
    if (!POLICY_HAS(v, effective_plan)) return 0;
    M7PolicyStats stats = {
        values[0], values[1], values[2], values[3], values[4], values[5],
        values[6], values[7], values[8], values[9], values[10], values[11],
        values[12], values[13], values[14], values[15],
        (uint32_t)values[16], (uint32_t)values[17]
    };
    m7_pacing_effective_plan(v, p, &stats);
    policy_stats(stats, values);
    return 1;
}

int streaming_policy_call(const M7PacingV1 *v, Policy *p, unsigned op,
                          const M7FrameMeta *meta, const uint64_t a[6],
                          uint64_t out[18]) {
    int latched = 0;
    switch (op) {
    case 0: v->reset(p); break;
    case 1:
        out[0] = v->plan(p, meta, a[0], a[1], &latched);
        out[1] = latched != 0;
        break;
    case 2: v->prepared(p, a[0], a[1]); break;
    case 3: v->commit(p, a[0], a[1], (int)a[2], (int)a[3], a[4]); break;
    case 4: v->feedback(p, a[0], a[1], (uint32_t)a[2], (uint32_t)a[3], a[4]); break;
    case 5: v->displayed(p, a[0], a[1], a[2]); break;
    case 6: v->disjoint(p); break;
    case 7:
        if (!POLICY_HAS(v, gpu_service)) return 0;
        v->gpu_service(p, a[0], a[1], a[2]);
        break;
    case 8:
        if (!POLICY_HAS(v, queue_horizon)) return 0;
        out[0] = v->queue_horizon(p, a[0]);
        break;
    case 9:
        if (!m7_pacing_has_timed_ready(v)) return 0;
        v->timed_ready(p,a[0],a[1],a[2],a[3],a[4]);
        break;
    case 10:
        if (!m7_pacing_has_timed_slot(v)) return 0;
        out[0] = v->timed_slot(p);
        break;
    case 11:
        if (!m7_pacing_has_intended_interval(v)) return 0;
        out[0] = v->intended_interval(p);
        break;
    case 12:
        if (!m7_pacing_has_comparison(v)) return 0;
        out[0] = v->repair_needed(p) != 0;
        break;
    case 13: {
        M7PacingScore score = {0};
        if (!m7_pacing_score(v, p, a[0], &score)) return 0;
        out[0]=score.eligible; out[1]=score.failed; out[2]=score.unavoidable;
        out[3]=score.worst_us; out[4]=score.history_us; out[5]=score.window_us;
        out[6]=score.accepted; out[7]=score.matched; out[8]=score.display;
        break;
    }
    case 15: case 18: case 19: {
        M7CaptureStats s = {0};
        M7CaptureWindow w = {0};
        if (op == 19 && !m7_pacing_has_capture_window(v)) return 0;
        if (op != 18 && m7_pacing_has_capture_window(v))
            out[7]=v->capture_stats_with_window(p,a[0],&s,&w)!=0;
        else v->capture_stats(p,a[0],&s);
        out[0]=s.median_us; out[1]=s.p95_us; out[2]=s.uncertainty_us; out[3]=s.eligible;
        out[4]=s.displayed; out[5]=s.endpoint; out[6]=s.dxgi_queue_us_plus_one;
        out[8]=w.median_low_us; out[9]=w.median_high_us;
        out[10]=w.p95_low_us; out[11]=w.p95_high_us;
        break;
    }
    case 16: {
        if (!m7_pacing_has_proposal(v)) return 0;
        M7TimingProposalV1 proposal = {sizeof(proposal), (uint32_t)a[2], a[3],
                                      (uint32_t)a[4], (uint32_t)a[5]};
        out[0]=v->plan_with_proposal(p,meta,a[0],a[1],&latched,&proposal);
        out[1]=latched!=0;
        break;
    }
    case 17: {
        if (!m7_pacing_has_repaint_stats(v)) return 0;
        M7RepaintStats s = {0};
        v->repaint_stats(p,&s);
        out[0]=s.submitted; out[1]=s.reconstructed; out[2]=(uint32_t)s.gain_ppm; out[3]=s.score_valid;
        break;
    }
    default: return 0;
    }
    return 1;
}

#include "draw_provider.h"
#include "repair_provider.h"

#ifdef _MSC_VER
#define ALIGNED(ptr, type) ((uintptr_t)(ptr) % __alignof(type) == 0)
#else
#define ALIGNED(ptr, type) ((uintptr_t)(ptr) % _Alignof(type) == 0)
#endif

// The presenter owns all borrowed GPU data and keeps it valid throughout the call.
int streaming_draw_call(const M7MediaV1 *api, void *ctx, const void *frame, size_t len,
                        unsigned op, float area[8], uint32_t *flags, uint64_t now) {
    if (op == 4) {
        if (!ALIGNED(frame, M7RepairFrameV1)) return -2;
        const M7RepairFrameV1 *r = frame;
        const M7RepairMediaV1 *m = (const M7RepairMediaV1 *)api;
        if (api->size < sizeof(*m) || !m->repair) return -3;
        if (!r || len < sizeof(*r) || r->size < sizeof(*r) || r->size > len || !r->frame)
            return -2;
        int status = m->repair(ctx, r, flags);
        return status < 0 ? -1 : status;
    }
    const M7DrawMediaV1 *d = (const M7DrawMediaV1 *)api;
    if (api->size < sizeof(*d)) return -3;
    if (!op) {
        if (!d->viewport) return -3;
        M7ViewportV1 v;
        memcpy(&v, area, sizeof(v));
        d->viewport(ctx, &v);
        memcpy(area, &v, sizeof(v));
        return 0;
    }
    if (op == 1) {
        if (!d->redraw) return -3;
        int status = d->redraw(ctx, now);
        return status < 0 ? -1 : status;
    }
    if (!ALIGNED(frame, M7DrawFrameV1)) return -2;
    const M7DrawFrameV1 *f = frame;
    if (!f || len < sizeof(*f) || f->size < sizeof(*f) || f->size > len ||
        !f->frame || !f->width || !f->height || !f->context ||
        (f->image_count && (!f->images || !ALIGNED(f->images, M7ImageV1) ||
                            !ALIGNED(f->image_size, M7ImageV1) || f->image_size < sizeof(M7ImageV1) ||
                            SIZE_MAX / f->image_size < f->image_count))) return -2;
    if (op == 2) {
        if (!d->effect) return -3;
        if (!m7_find_image(f, M7_IMAGE_PICTURE, NULL)) return -2;
        int status = d->effect(ctx,f);
        return status < 0 ? -1 : status;
    }
    if (op != 3 || !d->layer) return -3;
    if (f->colour != M7_COLOUR_SRGB) return -2;
    M7LayerV1 layer = {sizeof(layer), *flags, {0}};
    memcpy(layer.area, area, sizeof(layer.area));
    int status = d->layer(ctx, f, &layer);
    if (status < 0) return -1;
    *flags = layer.flags;
    memcpy(area, layer.area, sizeof(layer.area));
    return status;
}

int streaming_policy_clock(const M7PacingV1 *v, Policy *p, const void *storage, size_t len) {
    if (!ALIGNED(storage, M7CaptureClockReader)) return 0;
    const M7CaptureClockReader *reader = storage;
    if (reader && (len != sizeof(*reader) || !*reader)) return 0;
    v->capture_reader(p, reader ? *reader : NULL);
    return 1;
}
int streaming_policy_canvas(const M7PacingV1 *v, Policy *p, uint64_t now,
                            const void *storage, size_t len) {
    if (!ALIGNED(storage, M7GraphCanvas)) return -1;
    const M7GraphCanvas *canvas = storage;
    if (!canvas || len != sizeof(*canvas) || !canvas->label || !canvas->line) return -1;
    const void *picture = v->capture_graph(p, now);
    return picture ? v->draw_graph(picture, canvas) : 0;
}
unsigned streaming_policy_points(const M7PacingV1 *v, Policy *p, uint64_t now, M7GraphFrame *out, unsigned limit) {
    return v->points(p, now, out, limit);
}

void streaming_policy_capabilities(const M7PacingV1 *p, uint8_t out[13]) {
    out[0] = m7_pacing_compatible(p);
    out[1] = m7_pacing_has_capture_window(p);
    out[2] = m7_pacing_has_recovery(p);
    out[3] = m7_pacing_has_proposal(p);
    out[4] = m7_pacing_has_repaint_stats(p);
    out[5] = m7_pacing_has_comparison(p);
    out[6] = m7_pacing_has_timed_ready(p);
    out[7] = m7_pacing_has_intended_interval(p);
    out[8] = m7_pacing_has_timed_slot(p);
    out[9] = POLICY_HAS(p, score);
    out[10] = POLICY_HAS(p, effective_plan);
    out[11] = POLICY_HAS(p, gpu_service);
    out[12] = POLICY_HAS(p, queue_horizon);
}

int streaming_capture_correlate(uint64_t before, uint64_t relative, uint64_t after,
                                int64_t offset, uint64_t uncertainty, uint64_t generation,
                                M7CaptureClock *out) {
    return m7_capture_correlate(before, relative, after, offset, uncertainty, generation, out);
}
uint64_t streaming_interval_error(uint64_t a, uint64_t b) { return m7_interval_error(a,b); }
int streaming_interval_miss(uint64_t a, uint64_t b, uint64_t t) { return m7_interval_miss(a,b,t); }
M7Severity streaming_severity(uint64_t a, uint64_t b, uint64_t t) { return m7_severity(a,b,t); }
M7Severity streaming_add_severity(M7Severity a, M7Severity b) { m7_add_severity(&a,b); return a; }
M7Severity streaming_remove_severity(M7Severity a, M7Severity b) { m7_remove_severity(&a,b); return a; }
double streaming_loss_fraction(M7Severity s) { return m7_loss_fraction(s); }
int streaming_severity_met(M7Severity s, uint64_t goal) { return m7_severity_met(s,goal); }
void streaming_publish_score(uint64_t goal, const uint64_t score[9], M7Severity severity, uint64_t out[2]) {
    M7PolicyStats stats = {0};
    M7PacingScore sample = {score[0], score[1], score[2], score[3], score[4],
                            score[5], score[6], score[7], (uint32_t)score[8]};
    stats.goal_ppm = goal;
    m7_publish_score(&stats, &sample, severity);
    out[0] = stats.evaluated_us;
    out[1] = stats.quality_ppm;
}

#include "plugin_api.h"

// These helpers only search arrays the host already received from the SDK.
// Every result remains borrowed from its input. No library or dependency lookup.
const char *streaming_setting(const M7SettingV1 *pairs, const char *key) {
    return m7_setting(pairs, key);
}
int streaming_supported(const void *storage, size_t len, uint32_t index, const M7SupportedV1 **out) {
    if (!storage || !ALIGNED(storage, M7SupportedV1) || len < sizeof(M7SupportedV1)) return -1;
    const M7SupportedV1 *items = storage;
    const size_t stride = items->size;
    if (stride < sizeof(*items) || !ALIGNED(stride, M7SupportedV1) ||
        len % stride || len / stride > UINT32_MAX) return -1;
    *out = m7_supported(items, (uint32_t)(len / stride), index);
    if (*out && ((*out)->size != stride || !(*out)->id || !(*out)->contract)) return -1;
    return *out != NULL;
}
int streaming_find_api(const void *storage, size_t len, const char *source, const char *name,
                       uint32_t major, uint32_t size, const M7ApiV1 **out) {
    if (!storage || !ALIGNED(storage, M7ImportV1) || len < sizeof(M7ImportV1)) return -1;
    const M7ImportV1 *imports = storage;
    const size_t stride = imports->size;
    if (stride < sizeof(*imports) || !ALIGNED(stride, M7ImportV1) ||
        len % stride || len / stride > UINT32_MAX) return -1;
    const uint32_t count = (uint32_t)(len / stride);
    for (uint32_t i = 0; i < count; ++i) {
        const M7ImportV1 *item = (const M7ImportV1 *)((const char*)storage + i * stride);
        if (item->size != stride || (item->table && (!item->source || !item->name ||
                !ALIGNED(item->table, M7ApiV1) || item->table->size < sizeof(M7ApiV1)))) return -1;
    }
    *out = m7_find_api(imports, count, source, name, major, size);
    return *out != NULL;
}
int streaming_image(const void *storage, size_t len, uint32_t selector, int by_kind,
                    const char *name, const M7ImageV1 **out) {
    if (!storage || !ALIGNED(storage, M7DrawFrameV1) || len < sizeof(M7DrawFrameV1)) return -1;
    const M7DrawFrameV1 *f = storage;
    if (f->size < sizeof(*f) || f->size > len ||
        (f->image_count && (!f->images || !ALIGNED(f->images, M7ImageV1) ||
            f->image_size < sizeof(M7ImageV1) || !ALIGNED(f->image_size, M7ImageV1) ||
            SIZE_MAX / f->image_size < f->image_count))) return -1;
    *out = by_kind ? m7_find_image(f,selector,name) : m7_image(f,selector);
    return *out != NULL;
}
