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
        if (!m7_pacing_has_recovery(v)) return 0;
        v->gpu_service(p, a[0], a[1], a[2]);
        break;
    case 8:
        if (!m7_pacing_has_recovery(v)) return 0;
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
    case 14: {
        M7PolicyStats s = {0};
        char text[1024] = {0};
        v->snapshot(p, a[0], &s, text, sizeof(text));
        if (a[1]) m7_pacing_effective_plan(v,p,&s);
        out[0]=s.applied_us; out[1]=s.requested_us; out[2]=s.cap_us; out[3]=s.extra_us;
        out[4]=s.target_us; out[5]=s.samples; out[6]=s.coverage_frames;
        out[7]=s.coverage_misses; out[8]=s.coverage_window_us; out[9]=s.goal_ppm;
        out[10]=s.evaluated_us; out[11]=s.quality_ppm; out[12]=s.tolerance_us;
        out[13]=s.present_intervals; out[14]=s.present_hitches; out[15]=s.worst_added_us;
        out[16]=s.active; out[17]=s.evidence_valid;
        break;
    }
    case 15: {
        M7CaptureStats s = {0};
        M7CaptureWindow w = {0};
        if (m7_pacing_has_capture_window(v))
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
    default: return 0;
    }
    return 1;
}
