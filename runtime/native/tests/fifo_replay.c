// Single-viewer clock for scripts/replay-stalls.rs. Keep the rounding carry,
// adaptive reserve and hold limits in the production scheduler.
#include "../fifo_trials.h"
#include "../wayland_cadence.h"
#include "../pacing_provider.h"
#include <dlfcn.h>

static StreamingFifoClock fifo;
static StreamingFifoBuffer buffer;

static StreamingAdaptiveFifo adaptive;
static StreamingFifoControl control;
static uint64_t limit, base_limit;
static StreamingProjectionSlot projection;
static StreamingReadyHistory ready;
static unsigned goal, tolerance;
static StreamingFifoTrials *trials;
static StreamingPlayoutV6 trial_advance = streaming_predictive_at_age;
static StreamingPlayoutV6 trial_smooth = streaming_predictive_smooth;
static StreamingWholeTiming source;
static uint64_t source_header;
static StreamingPlayoutV5 advance = streaming_predictive_advance;
static StreamingPlayoutV4 legacy;
static const StreamingPacingV1 *api;
static Policy *policy;
static int latch, repair, no_hold;
static StreamingPacingScore score;
static uint64_t exact;
static StreamingWholeCadence displayed;
static int retimed;
static uint64_t projection_period;
static uint32_t projection_sequence;

// Optionally run the actual provider and its original-only pacing metric.
// Use the host code from this checkout for retirement, previews and repair.
int replay_provider(const char *path)
{
    void *module = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!module) return 0;
    StreamingGetPacingV1 query = (StreamingGetPacingV1)dlsym(module, "streaming_get_pacing_v1");
    trial_advance = (StreamingPlayoutV6)dlsym(module, "streaming_vrr_playout_v6");
    trial_smooth = (StreamingPlayoutV6)dlsym(module, "streaming_vrr_playout_v6_smooth");
    advance = (StreamingPlayoutV5)dlsym(module, "streaming_vrr_playout_v5");
    legacy = (StreamingPlayoutV4)dlsym(module, "streaming_vrr_playout_v4");
    api = query ? query() : NULL;
    return (advance || legacy) && streaming_pacing_compatible(api) &&
           streaming_pacing_has_timed_ready(api) && api->score;
}

int replay_reset(unsigned goal_bp, int use_repair, int allowance, unsigned history, unsigned band, int smooth, int immediate, int pending, int fixed_budget)
{
    no_hold = immediate;
    limit = streaming_fifo_limit(116, 120, allowance);
    // Three-pending simulations exercise the legacy provider clock.
    const int slots = pending == 1 && streaming_pacing_has_timed_slot(api);
    if (!limit && slots) limit = STREAMING_REPAIR_AGE_US;
    base_limit = STREAMING_REPAIR_AGE_US+streaming_fifo_extra(116, 120, allowance > 4000 ? 4000 : allowance);
    if (goal_bp && (!limit || (!advance && allowance > 4000))) return 0;
    goal = goal_bp;
    tolerance = band;
    if (goal && advance && trial_advance) {
        limit = streaming_fifo_capacity(8333);
        trials = streaming_trials_open(smooth && trial_smooth ? trial_smooth : trial_advance, limit, 8333, tolerance, goal, history);
        if (!trials) return 0;
        if (slots) streaming_trials_use_slots(trials,1000ULL*allowance/116);
        else trials->allowance = 1000ULL*allowance/116;
    }
    displayed = (StreamingWholeCadence){0};
    retimed = 0;
    repair = use_repair;
    latch = exact = 0;
    score = (StreamingPacingScore){0};
    if (api) {
        const int32_t settings[] = {1,allowance,(int32_t)goal,(int32_t)history,(int32_t)tolerance,smooth};
        policy = api->open(116,120,1,1,1,STREAMING_FIXED_ONE_PENDING |
            (fixed_budget ? STREAMING_FIXED_BUFFER_TIME : 0),settings);
        if (!policy) {
            free(trials);
            trials = NULL;
            return 0;
        }
    }
    adaptive = (StreamingAdaptiveFifo){0};
    control = (StreamingFifoControl){0};
    projection = (StreamingProjectionSlot){0};
    ready = (StreamingReadyHistory){0};
    fifo = (StreamingFifoClock){0};
    buffer = (StreamingFifoBuffer){0};
    return 1;
}

int replay_finish(uint64_t now, uint64_t out[10])
{
    const int measured_path = trials != NULL;
    StreamingPacingScore measured = {0};
    if (trials) {
        StreamingSeverity severity = {0};
        StreamingPolicyStats stats = {.goal_ppm=100ULL*goal};
        streaming_trials_window(trials,trials->run.flip,trials->duration,&measured,&severity);
        streaming_publish_score(&stats,&measured,severity);
        out[9] = stats.quality_ppm;
    }
    out[5] = measured.failed;
    out[6] = measured.eligible;
    StreamingPolicyStats hud = {0};
    if (policy) api->snapshot(policy,now,&hud,NULL,0);
    out[7] = hud.quality_ppm;
    out[8] = hud.evaluated_us;
    free(trials);
    trials = NULL;
    if (policy) api->close(policy);
    policy = NULL;
    out[0] = score.failed;
    out[1] = score.eligible;
    out[2] = score.unavoidable;
    out[3] = score.display;
    out[4] = exact;
    return measured_path;
}

void replay_plan(uint32_t seq, uint32_t rtp, uint64_t first, uint64_t assembled,
                 uint64_t start, uint64_t decoded, uint64_t prepared)
{
    if (!policy) return;
    StreamingFrameMeta meta = {.tags={seq,rtp,1,0}, .receive_us=first, .reassembled_us=assembled,
                        .decode_submit_us=start};
    uint64_t target = api->plan(policy, &meta, decoded, prepared, &latch);
    api->prepared(policy, decoded, prepared);
    if (trials && trials->slots) {
        if (target > prepared+STREAMING_VRR_QUEUE_HORIZON_US) target = 0;
        if (target > first+STREAMING_REPAIR_AGE_US) target = first+STREAMING_REPAIR_AGE_US;
        streaming_trials_slot(trials,seq,api->timed_slot(policy),target);
    }
}

void replay_projection(uint64_t deadline, uint64_t motion, uint64_t shift, uint32_t sequence)
{
    projection_period = motion + shift;
    projection_sequence = sequence;
    projection = advance ?
        streaming_fifo_projection(&control, projection, adaptive.deadline, deadline, motion, shift) :
        (StreamingProjectionSlot){deadline, motion+shift};
}

uint64_t replay_interval(void) { return advance ? adaptive.interval : 0; }
uint64_t replay_age(void) { return adaptive.age; }
unsigned replay_pressure(void) { return advance ? control.pressure : 0; }
uint64_t replay_lookahead(uint64_t first, uint64_t due, uint64_t now)
{
    if (no_hold || (trials && trials->slots)) return 0;
    return advance ? streaming_fifo_lookahead(first, due, now, 8333) : 0;
}

uint64_t replay_frame(uint32_t seq, uint32_t rtp, uint64_t first, uint64_t assembled,
                      uint64_t now, int commit, uint64_t header)
{
    StreamingWholeTiming s = {.next = {seq, rtp, 0, 1}, .receive = first, .assembled = assembled};
    if (goal) {
        StreamingAdaptiveFifo clock = adaptive;
        StreamingFifoControl preview = control;
        if (!commit && projection.deadline) return 0;
        const StreamingFifoWindow w = {projection, limit, header, 8333, tolerance, goal, base_limit};
        uint64_t due = trials ? streaming_trials_plan(trials, &clock, &preview, &s, &w, now) : advance ? advance(&clock, &preview, &s, &w, now) :
            streaming_adaptive_schedule(legacy, &clock, projection, &s, now, limit, 8333, tolerance);
        if (no_hold) clock.deadline = due = now;
        if (commit) {
            source = s;
            source_header = header;
            adaptive = clock;
            control = preview;
            projection = (StreamingProjectionSlot){0};
        }
        return due;
    }
    StreamingFifoClock clock = fifo;
    StreamingFifoBuffer b = buffer;
    uint64_t due = streaming_buffered_advance(&clock, &b, &s, now, streaming_fifo_hold(116, 120, 4000),
                                        streaming_fifo_extra(116, 120, 4000), 8333, 500);
    if (commit) {
        fifo = clock;
        buffer = b;
    }
    return due;
}

uint64_t replay_base(int delayed)
{
    if (goal) return adaptive.deadline;
    return fifo.cursor.deadline + (delayed ? buffer.offset : 0);
}

uint64_t replay_lead(void)
{
    if (goal) {
        const uint64_t lead = ready.calibrated;
        const uint64_t cap = streaming_fifo_lead_cap(8333);
        return advance && lead > cap ? cap : lead;
    }
    return 8333;
}

void replay_commit(uint64_t id, uint64_t receive, uint64_t target, uint64_t submit, uint64_t start)
{
    if (policy) api->commit(policy, id, submit, 1, latch, target > submit ? target : submit);
    streaming_trials_submit(trials, id, &source, source_header, adaptive.deadline, start, submit, adaptive.age);
    ready.pending[id % STREAMING_READY_PENDING] = (StreamingReadySample){
        .id=id, .target=target, .base=replay_base(0), .receive=receive, .age=adaptive.age,
        .decode_start=start};
}

// Match the live motion clock for an inserted picture and its return.
// Resolve while the original commit is current, before queuing feedback.
uint32_t replay_intended(uint32_t seq, uint32_t rtp, int projection_step, int shifted,
                         uint64_t flip)
{
    if (displayed.flip && flip-displayed.flip >= STREAMING_VRR_FEEDBACK_STALE_US) displayed.flip = 0;
    if (projection_step) {
        // The Wayland callback adds the requested motion period to the
        // preceding confirmed flip, independent of the submission deadline.
        const uint64_t due = displayed.flip + projection_period;
        const uint32_t sequence = projection_sequence;
        const unsigned intended = streaming_whole_projection_interval(&displayed,due,flip,sequence);
        streaming_whole_projection(&displayed,due,flip,tolerance,sequence);
        return intended;
    }
    const StreamingMotion motion = {seq,rtp,0,1};
    unsigned intended = streaming_whole_original_interval(&displayed,motion,flip);
    if (!displayed.projected && !retimed && !shifted && displayed.flip &&
        seq == displayed.last.seq+1 && policy && streaming_pacing_has_intended_interval(api))
        intended = api->intended_interval(policy);
    streaming_whole_original(&displayed,motion,flip,tolerance);
    retimed = shifted;
    return intended;
}

void replay_flip(uint64_t id, uint64_t flip, uint64_t now, unsigned intended)
{
    if (!goal) return;
    streaming_fifo_displayed(&control, flip, intended, tolerance, goal);
    streaming_trials_display(trials, id, flip, intended, &control, ready.min_phase);
    if (!id) return;
    streaming_ready_observe(&ready, id, 0, flip, 8333);
    if (policy) {
        api->displayed(policy, id, flip, now);
        if (streaming_pacing_score(api, policy, now, &score) && score.display && score.eligible) {
            const uint64_t passes = score.eligible-score.failed;
            exact += (10000*passes+score.eligible/2)/score.eligible == goal;
        }
    }
}

void replay_retire(uint64_t id, uint64_t gpu, uint64_t now)
{
    StreamingReadySample *p = &ready.pending[id % STREAMING_READY_PENDING];
    if (p->id != id || !p->base) return;
    if (goal) {
        if (advance) streaming_fifo_service(&control, p->decode_start, gpu, ready.calibrated);
        streaming_trials_gpu(trials, id, gpu, &control, ready.min_phase);
        streaming_adaptive_observe(&adaptive, p->receive, gpu, p->base, p->age,
                            ready.calibrated ? ready.calibrated : 8333, goal);
        streaming_ready_observe(&ready, id, gpu, 0, 8333);
        if (policy && !repair)
            api->timed_ready(policy, id, gpu-1000, gpu, ready.calibrated, now);
    } else {
        streaming_fifo_observe(&buffer, p->base, gpu, 8333);
    }
}

void replay_receipt(uint32_t seq, uint32_t rtp, uint64_t receive, uint64_t assembled, uint64_t service)
{
    if (goal)
        streaming_adaptive_receipt(&adaptive, seq, rtp, receive, assembled, service,
                            ready.calibrated ? ready.calibrated : 8333, goal);
    else
        streaming_fifo_receipt(&fifo, &buffer, seq, rtp, assembled, service, 8333);
}
