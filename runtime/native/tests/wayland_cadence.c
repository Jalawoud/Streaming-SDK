#include "../wayland_cadence.h"
#include "../../../modules/client/core-repair/playout.h"
#include <assert.h>
#include <stdio.h>

// Replay a known motion clock crossing RTP wrap. The previous presentation
// can be observed after this frame has already been planned.
static StreamingFlipSlot slot(unsigned i, unsigned ticks)
{
    uint64_t plan = 2000000 + ((uint64_t)i*ticks*100+4)/9;
    uint32_t stamp = UINT32_MAX-500000 + i*ticks;
    return (StreamingFlipSlot){.id=i, .seq=i, .period=(ticks*100+4)/9, .source=stamp,
        .motion=stamp, .plan=plan, .target=plan, .latest=plan+2000, .expires=plan+4500};
}

enum pattern { STEADY, SPIKES, VARIABLE, ALTERNATING };
static StreamingFlipStats replay(unsigned ticks, enum pattern pattern, int adjust)
{
    StreamingFlipSync s = {0};
    StreamingFlipStats stats = {0};
    uint32_t noise = 123;
    for (unsigned i=1; i<=2400; ++i) {
        StreamingFlipSlot b = slot(i,ticks);
        if (i%8 == 4) b.source += 90; // corrected late picture
        uint64_t now = b.plan-4000;
        if (now < s.last.flip) now = s.last.flip;
        if (adjust) b.target = streaming_flip_target(&s,&b,now,1600,8333,500);
        assert(b.target >= now+1600 && b.target <= b.latest);
        assert(b.target >= s.last.target+8333);
        b.submit = b.target-1500;
        noise = noise*1664525u + 1013904223u;
        int delay = 700;
        if (pattern == SPIKES && i%13 == 0) delay += 1400;
        if (pattern == VARIABLE) delay += (int)((noise>>8)%2401)-1200;
        if (pattern == ALTERNATING && i%2) delay += 1400;
        b.flip = b.target+delay;
        if (b.flip < s.last.flip+8333) b.flip = s.last.flip+8333;
        streaming_flip_observe(&s,&stats,b,500);
    }
    assert(stats.pairs == 2399 && stats.motion == 0 && stats.source == 600000);
    assert(stats.flip == stats.mismatch && stats.target == stats.submit);
    return stats;
}

// At 75 FPS one slot is 13,333 us. The last slot is late or early by
// 'error' relative to an otherwise constant 400 us presentation delay.
static StreamingFlipSync warm(int error)
{
    StreamingFlipSync s = {0};
    StreamingFlipStats stats = {0};
    for (unsigned i=1; i<=9; ++i) {
        StreamingFlipSlot b = slot(i,1200);
        b.submit = b.target-1500;
        b.flip = b.target+400+(i==9 ? error : 0);
        streaming_flip_observe(&s,&stats,b,500);
    }
    assert(s.count == 9 && stats.pairs == 8);
    return s;
}

static void budgets(void)
{
    StreamingFrameMeta m = {.tags={10,12000,1,0}, .receive_us=10000, .reassembled_us=11000,
                     .decode_submit_us=11500};
    StreamingFlipSlot b = streaming_flip_plan(&m,13000,22000,13000,11910,8333,0);
    assert(b.latest == 13000+13000+1600 && b.expires == 35000);
    assert(b.source == 12000 && b.motion == 11910);
    m.decode_submit_us = 18000;
    b = streaming_flip_plan(&m,19000,25000,13000,12000,8333,0);
    assert(b.latest == 19000+13000+1600-3000);
    b = streaming_flip_plan(&m,19000,25000,13000,12000,8333,6000);
    assert(b.latest == 19000+13000+1600-1000);
    m.receive_us = 5000;
    b = streaming_flip_plan(&m,19000,25000,13000,12000,8333,7000);
    assert(b.latest == 5000+25000);
    m.lost_packets = 1;
    assert(!streaming_flip_plan(&m,19000,25000,13000,12000,8333,0).period);
    m.lost_packets = 0;
    m.decode_submit_us = 24000;
    assert(!streaming_flip_plan(&m,24000,25000,13000,12000,8333,0).period);
    assert(!streaming_flip_plan(&m,24000,25000,13000,12000,8333,13000).period);
    assert(!streaming_flip_plan(&m,23000,25000,16000,12000,8333,0).period);
}

static void limits(void)
{
    // The tolerance boundary passes on either side of the motion step.
    StreamingFlipStats boundary = {0};
    StreamingFlipSync sync = {0};
    for (unsigned i=1; i<=4; ++i) {
        StreamingFlipSlot b = slot(i,900);
        b.submit = b.target-1500;
        b.flip = b.target+(i==2 ? 500 : i==4 ? 501 : 0);
        streaming_flip_observe(&sync,&boundary,b,500);
    }
    assert(boundary.pairs == 3 && boundary.over_tolerance == 1);
    StreamingFlipSlot b = slot(10,1200);
    uint64_t now = b.plan-5000;
    b.latest = b.plan+6500;
    for (unsigned tol=250; tol<=2000; tol+=250) {
        StreamingFlipSync s = warm(tol-1);
        assert(streaming_flip_target(&s,&b,now,1600,8333,tol) == b.plan);
        s = warm(tol);
        assert(streaming_flip_target(&s,&b,now,1600,8333,tol) == b.plan+tol);
        s = warm(6000);
        assert(streaming_flip_target(&s,&b,now,1600,8333,tol) == b.plan+6000);
    }
    StreamingFlipSync s = warm(1400);
    assert(streaming_flip_target(&s,&b,now,1600,8333,500) == b.plan+1400);
    assert(streaming_flip_target(&s,&b,now,1600,8333,250) == b.plan+1400);
    assert(streaming_flip_target(&s,&b,now,1600,8333,1500) == b.plan);
    // A short interval physically inside tolerance doesn't need delay.
    assert(streaming_flip_target(&s,&b,now,1600,13000,500) == b.plan);
    assert(streaming_flip_target(&s,&b,now,1600,13000,250) == b.plan+1400);
    // A paced original can differ from the fitted period. Its actual
    // motion, not the estimated period, sets the corrected spacing.
    b.motion += 36;
    assert(streaming_flip_target(&s,&b,now,1600,8333,500) == b.plan+1800);
    b.motion -= 36;
    // A plan that's already shifted needs only the remaining correction.
    b.plan += 300;
    assert(streaming_flip_target(&s,&b,now,1600,8333,500) == b.plan+1100);
    b.plan -= 300;
    assert(streaming_flip_target(&s,&b,b.plan-500,1600,8333,500) == b.plan+1400);
    b.latest = b.plan+40;
    assert(streaming_flip_target(&s,&b,now,1600,8333,500) == b.latest);
    b.seq++;
    assert(streaming_flip_target(&s,&b,now,1600,8333,500) == b.plan);
    b.seq--;
    b.hdr++;
    assert(streaming_flip_target(&s,&b,now,1600,8333,500) == b.plan);
    b.hdr--;
    s = warm(-1200);
    assert(streaming_flip_target(&s,&b,now,1600,8333,500) == b.plan-1200);
    b.earliest = b.plan-300;
    assert(streaming_flip_target(&s,&b,now,1600,8333,500) == b.earliest);
    b.earliest = 0;
    assert(streaming_flip_target(&s,&b,b.plan-1700,1600,8333,500) == b.plan-100);
    assert(streaming_flip_target(&s,&b,now,1600,13000,500) == s.last.target+13000);
    StreamingFlipStats stats = {0};
    b.submit = b.target-1500;
    b.flip = b.plan+400;
    b.id++;
    streaming_flip_observe(&s,&stats,b,500);
    assert(!stats.pairs && s.count==1);
    b.period = 0;
    streaming_flip_observe(&s,&stats,b,500);
    assert(!s.count && !s.last.id);
}

static void recovery(int error, int persistent)
{
    StreamingFlipSync s = warm(error);
    StreamingFlipStats stats = {0};
    for (unsigned i=10; i<=50; ++i) {
        StreamingFlipSlot b = slot(i,1200);
        b.latest = b.plan+6500;
        b.target = streaming_flip_target(&s,&b,b.plan-5000,1600,8333,500);
        b.submit = b.target-1500;
        b.flip = b.target+400+(persistent ? error : 0);
        if (i==10) {
            assert(b.target == b.plan+error);
            if (!persistent) assert(b.flip-s.last.flip == b.period);
        } else {
            assert(llabs((int64_t)(b.flip-s.last.flip)-b.period) < 500);
        }
        if (i>=40) assert(b.target == b.plan);
        streaming_flip_observe(&s,&stats,b,500);
    }
}

// Two repeats are not proof of a cycle. A changed delay must invalidate
// the forecast immediately, including when the history wraps.
static void cycles(void)
{
    int periodic = 0;
    for (unsigned period=3; period<=STREAMING_FLIP_MAX_CYCLE; ++period) {
        StreamingFlipSync sync = {0};
        StreamingFlipStats stats = {0};
        const unsigned end = 6*period;
        for (unsigned i=1; i<=end; ++i) {
            StreamingFlipSlot b = slot(i,1200);
            b.submit = b.target-1600;
            b.flip = b.target + (i%period==1 ? 2100 : 700);
            streaming_flip_observe(&sync,&stats,b,500);
            if (i==2*period && i>=STREAMING_FLIP_WINDOW)
                assert(streaming_flip_delay(&sync,500,&periodic)==700 && !periodic);
            if (i%period==0 && i>=3*period)
                assert(streaming_flip_delay(&sync,500,&periodic)==2100 && periodic);
        }
        StreamingFlipSlot b = slot(end+1,1200);
        b.submit = b.target-1600;
        b.flip = b.target+700;
        streaming_flip_observe(&sync,&stats,b,500);
        assert(streaming_flip_delay(&sync,500,&periodic)==700 && !periodic);
        b.id += 2;
        b.seq += 2;
        streaming_flip_observe(&sync,&stats,b,500);
        assert(sync.count==1 && !sync.steady);
    }
}

// A stable motion clock with independent, bounded display delays. Use every
// interval, including warmup. The controller sees the delay only after the
// target has been chosen. The source clock must never follow the correction.
static StreamingFlipStats bounded_delay(unsigned ticks, unsigned jitter, uint32_t seed)
{
    StreamingFlipSync sync = {0};
    StreamingFlipStats stats = {0};
    int64_t sum = 0;
    for (unsigned i=1; i<=10001; ++i) {
        StreamingFlipSlot b = slot(i,ticks);
        b.refresh = 8333;
        b.earliest = b.plan-4000;
        b.latest = b.plan+4000;
        b.expires = b.plan+5000;
        uint64_t now = b.plan-5000;
        if (now < sync.last.flip+150) now = sync.last.flip+150;
        b.target = streaming_flip_target(&sync,&b,now,1600,b.refresh,500);
        assert(b.target >= now+1600 && b.target >= b.earliest && b.target <= b.latest);
        assert(b.target >= sync.last.target+b.refresh);
        assert(b.target+3200 >= b.plan && b.target <= b.plan+1600);
        if (jitter <= 200) assert(b.target == b.plan);
        sum += (int64_t)b.target-(int64_t)b.plan;
        b.submit = b.target-1600;
        seed ^= seed<<13;
        seed ^= seed>>17;
        seed ^= seed<<5;
        b.flip = b.target+500+(seed>>8)%(2*jitter+1)-jitter;
        if (b.flip < sync.last.flip+b.refresh) b.flip = sync.last.flip+b.refresh;
        streaming_flip_observe(&sync,&stats,b,500);
    }
    assert(sync.steady == STREAMING_FLIP_HISTORY-1);
    assert(stats.pairs == 10000 && stats.motion == 0 && stats.submit == stats.target);
    assert(sum < 10000*500);
    return stats;
}

static void variable_feedback(void)
{
    const unsigned ticks[] = {1500,1250,1200,1125,1000,900};
    for (unsigned j=0; j<sizeof(ticks)/sizeof(*ticks); ++j) {
        StreamingFlipStats quiet = bounded_delay(ticks[j],200,313+j);
        assert(!quiet.adjusted && !quiet.over_tolerance);
        unsigned pairs = 0, missed = 0, severe = 0;
        for (unsigned k=0; k<8; ++k) {
            StreamingFlipStats s = bounded_delay(ticks[j],400,5618743+(k*6+j)*19577);
            pairs += s.pairs;
            missed += s.over_tolerance;
            severe += s.motion_over_1ms;
        }
        assert(missed*200 <= pairs && !severe);
    }

    // A short burst, an oversized observation or a change of output must
    // not activate the wider correction. A stable periodic pair has priority.
    StreamingFlipSync s = {0};
    StreamingFlipStats stats = {0};
    int64_t delay;
    unsigned slack;
    for (unsigned i=1; i<=STREAMING_FLIP_HISTORY; ++i) {
        StreamingFlipSlot b = slot(i,1200);
        b.submit = b.target-1600;
        b.flip = b.target+(i%2 ? 300 : 900);
        streaming_flip_observe(&s,&stats,b,500);
        if (i<3*STREAMING_FLIP_WINDOW)
            assert(!streaming_flip_variable_delay(&s,500,&delay,&slack));
    }
    StreamingFlipSlot b = slot(STREAMING_FLIP_HISTORY+1,1200);
    assert(streaming_flip_target(&s,&b,b.plan-5000,1600,8333,500) == b.plan+600);
    s.offsets[s.cursor] = STREAMING_REPAIR_AGE_US+1;
    assert(!streaming_flip_variable_delay(&s,500,&delay,&slack));
    b.submit = b.target-1600;
    b.flip = b.target+500;
    b.hdr++;
    streaming_flip_observe(&s,&stats,b,500);
    assert(s.count == 1 && !s.steady);
}

// A 60 FPS game on a 119.94 Hz compositor. Each target changes by less
// than tolerance, but crossing the next blank changes scanout by 8.34 ms.
static StreamingFlipStats quantized(int adjust, unsigned offset)
{
    const unsigned refresh = 8337;
    StreamingFlipSync s = {0};
    StreamingFlipStats stats = {0};
    for (unsigned i=1; i<=720; ++i) {
        StreamingFlipSlot b = slot(i,1500);
        b.refresh = refresh;
        b.target = b.plan += abs((int)(i%100)-50)*110;
        b.latest = b.plan+7500;
        uint64_t gate = b.plan-9000;
        if (gate < s.last.flip+150) gate = s.last.flip+150;
        if (adjust) b.target = streaming_flip_target(&s,&b,gate,1600,refresh,500);
        assert(b.target <= b.latest && b.target >= gate+1600);
        b.submit = b.target-1570;
        b.flip = ((b.submit+1000+refresh-1-offset)/refresh)*refresh+offset;
        streaming_flip_observe(&s,&stats,b,500);
    }
    assert(s.quantized && stats.pairs == 719);
    // A single non-quantized flip releases the panel assumption.
    StreamingFlipSlot b = slot(721,1500);
    b.refresh = refresh;
    b.submit = b.target-1570;
    b.flip = s.last.flip+17000;
    streaming_flip_observe(&s,&stats,b,500);
    assert(!s.quantized && !s.aligned);
    return stats;
}

// Drive the real UHD repair planner and the one-pending gate together.
// Delivery and display delays are synthetic; each hold affects the next
// decoder start, not the previous_target_us supplied to the repair clock.
static StreamingFlipStats pipeline(unsigned fps, int adjust, unsigned seed)
{
    StreamingFlipSync s = {0};
    StreamingFlipStats stats = {0};
    RepairClock clock = {.async_uhd=1, .elastic=1};
    uint64_t previous = 0, submit = 0, flip = 0;
    for (unsigned i=1; i<=4200; ++i) {
        seed = seed*1664525u+1013904223u;
        uint32_t ticks = (i*90000+fps/2)/fps + seed%181-90;
        uint64_t arrive = 500000+(uint64_t)ticks*100/9+(seed>>8)%700;
        uint64_t decode = arrive+180;
        if (decode < submit+300) decode = submit+300;
        uint64_t start = decode+3300+seed%1200;
        StreamingFrameMeta m = {.tags={i,ticks,1,1}, .receive_us=arrive-700,
                         .reassembled_us=arrive, .decode_submit_us=decode};
        RepairSlot r = repair_slot_impl(&clock,1,i,&m,start-80,start,previous,
                                       8333,500,4000,REPAIR_ADAPTIVE);
        uint64_t plan = r.target ? r.target : arrive+10700;
        uint64_t now = start+350;
        if (now < flip+150) now = flip+150;
        StreamingFlipSlot b = streaming_flip_plan(&m,start,plan,r.period,r.run ? r.phase : ticks,8333,0);
        b.id = i;
        b.target = plan; // ordinary VRR fallback without an accepted FSR slot
        if (adjust && b.period) b.target = streaming_flip_target(&s,&b,now,1600,8333,500);
        if (b.target != plan && b.period) {
            assert(b.target >= now+1600 && b.target <= b.latest);
            assert(b.target <= m.receive_us+STREAMING_REPAIR_AGE_US);
            assert(b.target >= s.last.target+8333);
        }
        submit = (now > b.target-1600 ? now : b.target-1600)+70;
        previous = submit <= b.target || submit <= plan ? plan : submit+1600;
        uint64_t visible = b.target+700+(seed>>12)%2401-1200;
        if (visible < flip+8333) visible = flip+8333;
        if (visible < submit+500) visible = submit+500;
        uint64_t gpu = start+(r.run ? 4000 : 1850);
        if (visible < gpu) visible = gpu;
        b.submit = submit;
        b.flip = flip = visible;
        streaming_flip_observe(&s,&stats,b,500);
    }
    return stats;
}

static void compare_pipeline(unsigned fps)
{
    StreamingFlipStats totals[2] = {0};
    for (unsigned i=0; i<24; ++i) {
        for (int adjust=0; adjust<=1; ++adjust) {
            StreamingFlipStats sample = pipeline(fps,adjust,123+i*37);
            assert(sample.pairs > 4000);
            totals[adjust].pairs += sample.pairs;
            totals[adjust].motion_over_1ms += sample.motion_over_1ms;
            totals[adjust].over_tolerance += sample.over_tolerance;
            totals[adjust].mismatch += sample.mismatch;
        }
    }
    StreamingFlipStats a = totals[0], b = totals[1];
    // Compare rates, not counts: ordinary VRR can take back individual slots.
    assert((uint64_t)b.pairs*1000 >= (uint64_t)a.pairs*999);
    assert((uint64_t)b.over_tolerance*a.pairs < (uint64_t)a.over_tolerance*b.pairs);
    assert((uint64_t)b.motion_over_1ms*a.pairs < (uint64_t)a.motion_over_1ms*b.pairs);
    assert(b.mismatch*a.pairs < a.mismatch*b.pairs);
    printf("%u FPS UHD: %u -> %u matched, %u -> %u over 500us, %u -> %u over 1ms\n",
           fps,a.pairs,b.pairs,a.over_tolerance,b.over_tolerance,a.motion_over_1ms,b.motion_over_1ms);
}

static void whole_feedback_recovery(void)
{
    StreamingWholeTiming t = {.sent={1,900,1,1}, .next={2,1800,1,1}, .handoff=100000,
                       .receive=99000, .assembled=100000, .reserve=10000};
    StreamingWholeClock *c = &t.clock;
    for (unsigned i=1; i<=8; i++)
        streaming_whole_feedback(c, i*10000+5000, i*10000, 0, 8333, 500);
    assert(c->delay == 5000 && c->phase == 0);
    assert(streaming_whole_target(&t, 0, 105000, 0, 500) == 110000);
    // A 400 us shift in the last flip is partly absorbed by the estimate.
    streaming_whole_feedback(c, 105400, 100000, 0, 8333, 500);
    assert(c->delay == 5050 && c->phase == 350);
    assert(streaming_whole_target(&t, 0, 105000, 0, 500) == 110350);
    // A late swap changes recovery, never the ordinary display estimate.
    streaming_whole_feedback(c, 117400, 100000, 115400, 8333, 500);
    t.next = (StreamingMotion){3,2700,1,1};
    assert(c->delay == 5050 && c->phase == 2350);
    assert(streaming_whole_target(&t, 0, 117400, 120000, 500) == 121000);
    // A buffered recovery can spend only the slack before the half-refresh guard.
    t.reserve = 12710;
    t.receive = 100000;
    assert(streaming_whole_target(&t, 0, 117400, 120000, 500) == 125000 - 8333/2);
    t.reserve = 10000;
    t.receive = 95400;
    assert(streaming_whole_target(&t, 0, 117400, 120000, 500) == 120400);
    // A refresh-limited flip cannot teach the delay. A missing observation
    // breaks the chain, even if the next packet happens to be contiguous.
    streaming_whole_feedback(c, 125733, 120000, 0, 8333, 500);
    assert(c->delay == 5050);
    streaming_whole_feedback(c, 0, 0, 0, 8333, 500);
    assert(!c->phase && !c->samples && !c->previous);
    assert(streaming_whole_target(&t, 0, 117400, 120000, 500) == 120000);
}

static void whole_feedback_headroom(void)
{
    StreamingWholeTiming t = {.sent={1,900,1,1}, .next={2,1800,1,1}, .handoff=100000,
                       .receive=95000, .assembled=95790, .reserve=12710,
                       .clock={.previous=105800, .phase=800, .refresh=8333,
                               .samples=STREAMING_WHOLE_WARMUP}};
    // A 1.5 ms arrival displacement used to cancel the entire correction.
    assert(streaming_whole_target(&t, 0, 105800, 0, 500) == 109938+800);
    t.clock.phase = 2100;
    assert(streaming_whole_target(&t, 0, 105800, 0, 500) == 109938+2000);
    t.clock.phase = -2100;
    assert(streaming_whole_target(&t, 0, 105800, 0, 500) == 109938-1000);
    // Do not wait out a correction near expiration or the refresh floor.
    t.clock.phase = 800;
    t.receive = 90000;
    assert(streaming_whole_target(&t, 0, 105800, 0, 500) == 109938);
    t.receive = 95000;
    t.next.rtp = 1650;
    assert(streaming_whole_target(&t, 0, 105800, 0, 500) == 108341);
    // The single-frame allowance has no extra buffer.
    t.next.rtp = 1800;
    t.reserve = streaming_whole_reserve(116,120,1000);
    t.assembled = 108500 - t.reserve;
    assert(streaming_whole_target(&t, 0, 105800, 0, 500) == 109938);
}

static void timed_fifo_budget(void)
{
    assert(streaming_fifo_hold(116, 120, 4000) == 25000);
    assert(streaming_fifo_hold(116, 120, 1000) == 8620 + 1600);
    assert(!streaming_fifo_hold(120, 120, 1000));
    StreamingFifoClock fifo = {0};
    StreamingWholeTiming s = {.next={1,900,1,1}, .receive=100000, .assembled=104000};
    const uint64_t hold = streaming_fifo_hold(116, 120, 4000);
    assert(streaming_fifo_advance(&fifo, &s, 105000, hold) == 125000);
    // Early arrival trims the overrun, it does not restart a smaller hold.
    s.next = (StreamingMotion){2,1800,1,1};
    s.receive = 109900;
    s.assembled = 114000;
    assert(streaming_fifo_advance(&fifo, &s, 115000, hold) == 134900);
    // Even at expiry the following slot stays anchored to source time.
    s.next = (StreamingMotion){3,2700,1,1};
    s.receive = 120000;
    s.assembled = 145000;
    assert(!streaming_fifo_advance(&fifo, &s, 145000, hold));
    s.next = (StreamingMotion){4,3600,1,1};
    s.receive = 130000;
    s.assembled = 145100;
    assert(streaming_fifo_advance(&fifo, &s, 145200, hold) == 154900);
    // A superseded picture still tells us how late a real draw would
    // have been. The estimate must not advance the presentation clock
    // or raise the buffer on a single outlier.
    StreamingFifoBuffer late = {.epoch=154900};
    streaming_fifo_receipt(&fifo, &late, 5, 4500, 160000, 5000, 8333);
    assert(late.peak == 8433 && !late.second);
    streaming_fifo_receipt(&fifo, &late, 4, 4500, 160000, 5000, 8333);
    streaming_fifo_receipt(&fifo, &late, 12, 4500, 160000, 5000, 8333);
    streaming_fifo_receipt(&fifo, &late, 5, 13500, 260000, 5000, 8333);
    streaming_fifo_receipt(&fifo, &late, 5, 4500, 160000, STREAMING_REPAIR_AGE_US+1, 8333);
    assert(late.peak == 8433 && !late.second);
    streaming_fifo_receipt(&fifo, &late, 6, 5400, 168000, 5000, 8333);
    assert(late.peak == 8433 && late.second == 6433);
    assert(fifo.cursor.deadline == 154900 && fifo.cursor.source.seq == 4);
    // Test both signs of clock skew and rollover for several minutes.
    for (int sign = -1; sign <= 1; sign += 2) {
        fifo = (StreamingFifoClock){0};
        for (int i=0; i<30000; ++i) {
            s.next = (StreamingMotion){UINT32_MAX-1000+i,UINT32_MAX-10100+900*i,0,1};
            s.receive = 200000 + i*10000 + sign*(i/2) + (i%7)*300;
            s.assembled = s.receive + 4000;
            uint64_t prev = fifo.cursor.deadline;
            uint64_t due = streaming_fifo_advance(&fifo, &s, s.assembled, hold);
            assert(due <= s.receive + 25000 && due >= s.receive + 22500);
            if (i) assert(due >= prev+9900 && due <= prev+10100);
        }
    }

    StreamingReadyHistory r = {0};
    for (uint64_t id=1; id<=256; ++id) {
        const uint64_t target = 100000 + id*10000;
        // Early GPU work produces a flip 1450 us before the WSI request.
        // On GPU-bound frames the compositor needs 5250 us after rendering.
        const uint64_t gpu = target - (id % 2 ? 9000 : 2000);
        const uint64_t flip = id % 2 ? target - 1450 : gpu + 5250;
        r.pending[id % STREAMING_READY_PENDING] = (StreamingReadySample){.id=id,.target=target};
        if (id % 2) streaming_ready_observe(&r, id, gpu, 0, 8333);
        streaming_ready_observe(&r, id, 0, flip, 8333);
        streaming_ready_observe(&r, id, gpu, 0, 8333);
        streaming_ready_observe(&r, id, 0, flip, 8333);
        if (id >= 16) assert(r.lead == 6700);
    }
    assert(r.count == STREAMING_READY_SAMPLES && r.cursor == 0);
    r.pending[1] = (StreamingReadySample){.id=257,.target=3000000};
    streaming_ready_observe(&r, 249, 2999000, 3000100, 8333);
    assert(!r.pending[1].gpu && r.pending[1].id == 257);
    // Once the reserve works, flip - gpu includes the intentional hold.
    // That hold must not ratchet up the ordinary compositor requirement.
    for (uint64_t id=257; id<=384; ++id) {
        const uint64_t target = 100000 + id*10000;
        r.pending[id % STREAMING_READY_PENDING] = (StreamingReadySample){.id=id,.target=target};
        streaming_ready_observe(&r, id, target-12500, target-1450, 8333);
    }
    assert(r.lead == 8333 && r.calibrated == 6700);
}

static void buffered_fifo(void)
{
    assert(!streaming_fifo_extra(116, 120, 1000));
    assert(!streaming_fifo_extra(120, 120, 4000));
    assert(streaming_fifo_extra(60, 120, 4000) == 10000);
    const uint64_t extra = streaming_fifo_extra(116, 120, 4000);
    assert(extra == 9482);
    StreamingFifoClock clock = {0};
    StreamingFifoBuffer b = {0};
    uint64_t previous = 0;
    StreamingWholeTiming s = {0};
    for (unsigned i = 0; i < 1000; ++i) {
        s.next = (StreamingMotion){UINT32_MAX-60+i,UINT32_MAX-54999+900*i,0,1};
        s.receive = 1000000 + i*10000;
        s.assembled = s.receive + 5000;
        const uint64_t base = s.receive + 25000;
        uint64_t due = streaming_buffered_advance(&clock, &b, &s, s.assembled+1000,
                                           25000, extra, 8333, 500);
        assert(clock.cursor.deadline == base && due == base + b.offset);
        assert(due <= s.receive + 34482);
        if (i) assert(due >= previous + 9969 && due <= previous + 10125);
        if (i <= 2) assert(due == base); // a single outlier cannot extend the hold
        if (i == 3) assert(due == base + 125);
        if (i == 90) assert(due == base + extra);
        if (i == 999) assert(due == base); // stable input returns the extra latency
        previous = due;
        streaming_fifo_observe(&b, base, (i == 0 || i == 2) ? base+4000 : base-12000, 7000);
    }
    // Decay must not ask for an interval the display cannot deliver.
    b.offset = 8000;
    s.next.seq++;
    s.next.rtp += 750;
    s.receive += 8333;
    s.assembled = s.receive + 5000;
    uint64_t due = streaming_buffered_advance(&clock, &b, &s, s.receive+26000,
                                       25000, extra, 8333, 500);
    assert(b.offset == 8000 && due == s.receive + 33000);
    uint64_t old = clock.cursor.deadline;
    s.next.hdr = 1;
    s.receive += 9000;
    s.assembled = s.receive + 5000;
    assert(streaming_buffered_advance(&clock, &b, &s, s.assembled, 25000, extra, 8333, 500)
           == s.receive + 25000);
    streaming_fifo_observe(&b, old, old+10000, 7000);
    assert(!b.offset && !b.peak && !b.previous);
    s.next.valid = 0;
    assert(!streaming_buffered_advance(&clock, &b, &s, s.assembled, 25000, extra, 8333, 500));
    assert(!b.epoch && !clock.cursor.deadline);
}

static void source_playout(void)
{
    StreamingPlayout c = {0};
    StreamingWholeTiming s = {.next={UINT32_MAX,UINT32_MAX-899,1,1},
        .receive=99000, .assembled=100000, .reserve=12000};
    assert(streaming_playout_advance(&c, &s, 100100) == 112000);
    // A late decode after wrap cannot drag the rest of the timeline with it.
    s.next = (StreamingMotion){0,0,1,1};
    s.receive = 110000;
    s.assembled = 123000;
    assert(streaming_playout_advance(&c, &s, 126000) == 122000);
    s.handoff = 127000;
    s.clock.phase = 8000;
    s.receive = 119000;
    s.assembled = 127500;
    s.next = (StreamingMotion){1,900,1,1};
    assert(streaming_playout_advance(&c, &s, 128000) == 132000);
    s.next = (StreamingMotion){4,4050,1,1};
    s.receive = 155000;
    s.assembled = 156000;
    assert(streaming_playout_advance(&c, &s, 157000) == 167000);
    // Every ninth increment is exact. Never accumulate per-frame rounding.
    for (int i=1; i<=900; ++i) {
        s.next.seq++;
        s.next.rtp += 751;
        s.receive = 155000 + i*75100/9;
        s.assembled = s.receive + 2000;
        assert(streaming_playout_advance(&c, &s, s.assembled) == 167000u + (i*75100u+4)/9);
    }
    assert(!streaming_playout_advance(&c, &s, s.receive+25000));
    assert(!c.deadline);
    s.assembled = s.receive + 20000;
    assert(streaming_playout_advance(&c, &s, s.assembled) == s.receive+25000);

    StreamingWholeCadence m = {0};
    streaming_whole_original(&m, (StreamingMotion){2,1800,0,1}, 20000, 500);
    streaming_whole_projection(&m, 30000, 30000, 500, 3);
    streaming_whole_projection(&m, 45000, 45000, 500, 4);
    streaming_whole_original(&m, (StreamingMotion){5,4950,0,1}, 55000, 500);
    assert(m.recovery == 1 && m.to_swap == 2 && m.evaluated_us == 35000 && !streaming_whole_misses(&m));
    streaming_whole_projection(&m, 65000, 65000, 500, 6);
    streaming_whole_projection(&m, 75000, 75000, 500, 6);
    streaming_whole_original(&m, (StreamingMotion){8,7650,0,1}, 85000, 500);
    assert(m.recovery == 1); // No feedback for sequence 7.

    // A 25 ms game interval gets one intermediate projection. The real
    // frame keeps its own sequence and contributes exactly the other half.
    m = (StreamingWholeCadence){0};
    streaming_whole_original(&m, (StreamingMotion){5,4500,0,1}, 100000, 500);
    streaming_whole_projection(&m, 112500, 112500, 500, 6);
    assert(m.last.rtp == 5625);
    streaming_whole_original(&m, (StreamingMotion){6,6750,0,1}, 125000, 500);
    streaming_whole_original(&m, (StreamingMotion){7,7650,0,1}, 135000, 500);
    assert(m.to_swap == 1 && m.recovery == 1 && m.ordinary == 1);
    assert(m.evaluated_us == 35000 && !streaming_whole_misses(&m));

    // Four repairs inside a single 60 ms source interval, then a real
    // endpoint. No extra sequence numbers or unscored intervals.
    for (unsigned i=1; i<=4; ++i)
        streaming_whole_projection(&m, 135000+12000*i, 135000+12000*i, 500, 8);
    streaming_whole_original(&m, (StreamingMotion){8,13050,0,1}, 195000, 500);
    assert(m.to_swap == 5 && m.recovery == 2 && m.ordinary == 1);
    assert(m.evaluated_us == 95000 && !streaming_whole_misses(&m));
}

static void whole_frames(void)
{
    // Deck attempts 36538-36540. The second swap was only 193 us off
    // its preceding step but 4959 us late relative to the original.
    StreamingWholeCadence chain = {0};
    streaming_whole_original(&chain, (StreamingMotion){36018,37986729,1,1}, 422827974, 500);
    streaming_whole_projection(&chain, chain.flip+19911, 422852651, 500, 36019);
    streaming_whole_projection(&chain, chain.flip+12144, 422864988, 500, 36020);
    assert(chain.to_swap==2 && chain.swap_misses==1 && chain.phase_misses==2);
    assert(chain.flip-chain.projection_target==4959);
    streaming_whole_original(&chain, (StreamingMotion){36020,37990708,1,1}, 422873322, 500);
    streaming_whole_swap(&chain, chain.flip+10000, chain.flip+10500, 500);
    assert(chain.to_swap==3 && chain.phase_misses==2);

    assert(streaming_whole_reserve(116, 120, 1000) == 8333 + 1600);
    assert(streaming_whole_reserve(116, 120, 4000) == 8333 + 2777 + 1600);
    assert(streaming_whole_reserve(116, 120, 250) == 2155 + 1600);
    assert(!streaming_whole_reserve(120, 120, 1000));
    StreamingWholeTiming t = {.sent={1,900,1,1}, .next={2,1800,1,1},
        .handoff=100000, .receive=101000, .assembled=102000, .reserve=9933};
    assert(streaming_whole_target(&t, 119000, 105000, 0, 500) == 110062);
    // A half-millisecond packet excursion consumes reserve without
    // moving the display instant by the same amount.
    t.receive = 99000;
    t.assembled = 100567;
    assert(streaming_whole_target(&t, 0, 105000, 0, 500) == 110008);
    assert(streaming_whole_target(&t, 119000, 105000, 0, 500) == 110008);
    t.assembled = t.receive = 99500;
    assert(streaming_whole_target(&t, 105000, 105000, 0, 500) == 109992);
    t.assembled = t.receive = 98500;
    assert(streaming_whole_target(&t, 105000, 105000, 0, 500) == 109938);
    t.next = (StreamingMotion){3, 2790, 1, 1};
    assert(streaming_whole_target(&t, 125000, 115000, 120000, 500) == 121000);
    t.receive = 94500;
    assert(streaming_whole_target(&t, 119000, 115000, 0, 500) == 119000);
    t.next.valid = 0;
    assert(streaming_whole_target(&t, 103000, 102000, 0, 500) == 103000);
    t.next.valid = 1;
    t.receive = 80000;
    assert(streaming_whole_target(&t, 0, 104000, 0, 500) == 105000);
    assert(streaming_whole_target(&t, 0, 105000, 0, 500) == 0);

    StreamingWholeCadence c = {0};
    // 10 ms steps across both sequence and RTP wrap. Boundary errors of
    // exactly 500 us pass. A late projection can make recovery early.
    streaming_whole_original(&c, (StreamingMotion){UINT32_MAX-1, UINT32_MAX-899, 1, 1}, 100000, 500);
    streaming_whole_original(&c, (StreamingMotion){UINT32_MAX, 0, 1, 1}, 110500, 500);
    streaming_whole_swap(&c, 120500, 121001, 500);
    streaming_whole_original(&c, (StreamingMotion){1, 1800, 1, 1}, 130500, 500);
    assert(c.ordinary == 1 && c.ordinary_misses == 0);
    assert(c.to_swap == 1 && c.swap_misses == 1);
    assert(c.recovery == 1 && c.recovery_misses == 1);
    assert(c.evaluated_us == 30500);
    // Both sides of the replacement miss by 1 us. Count each once.
    assert(streaming_whole_misses(&c) == 2);
    // A retained picture depicts a later motion step despite sharing the
    // predicted sequence. The projection must still be counted only once.
    streaming_whole_swap(&c, 140500, 140000, 500);
    streaming_whole_original(&c, (StreamingMotion){2, 3600, 1, 1}, 150000, 500);
    assert(c.to_swap == 2 && c.swap_misses == 1);
    assert(c.recovery == 2 && c.recovery_misses == 1);
    // Gaps, invalid RTP, format changes and uncorrelated swaps break pairs.
    streaming_whole_original(&c, (StreamingMotion){4, 5400, 1, 1}, 170000, 500);
    streaming_whole_original(&c, (StreamingMotion){5, 6300, 1, 0}, 180000, 500);
    streaming_whole_swap(&c, 190000, 190000, 500);
    streaming_whole_original(&c, (StreamingMotion){7, 8100, 1, 1}, 200000, 500);
    streaming_whole_original(&c, (StreamingMotion){8, 9000, 0, 1}, 210000, 500);
    assert(c.ordinary == 1 && c.to_swap == 2 && c.recovery == 2);
    streaming_whole_original(&c, (StreamingMotion){9, 9900, 0, 1}, 220501, 500);
    assert(c.ordinary == 2 && c.ordinary_misses == 1);
    streaming_whole_swap(&c, 230501, 230501, 500);
    streaming_whole_swap(&c, 240501, 240501, 500);
    streaming_whole_swap(&c, 250501, 250501, 500);
    streaming_whole_original(&c, (StreamingMotion){10, 13500, 0, 1}, 260501, 500);
    assert(c.to_swap == 5 && c.swap_misses == 1);
    assert(c.recovery == 3 && c.recovery_misses == 1);
}

int main(void)
{
    source_playout();
    timed_fifo_budget();
    buffered_fifo();
    whole_frames();
    whole_feedback_recovery();
    whole_feedback_headroom();
    budgets();
    limits();
    cycles();
    variable_feedback();
    for (unsigned offset=0; offset<8337; offset+=333) {
        StreamingFlipStats base = quantized(0,offset), corrected = quantized(1,offset);
        assert(corrected.over_tolerance <= 3 && corrected.mismatch < base.mismatch);
    }
    recovery(6000,0);
    recovery(-1200,0);
    recovery(2000,1);
    compare_pipeline(76);
    compare_pipeline(116);
    const unsigned ticks[] = {1500,1250,1170,1000};
    for (unsigned i=0; i<sizeof ticks/sizeof *ticks; ++i) {
        for (int p=STEADY; p<=ALTERNATING; ++p) {
            StreamingFlipStats base = replay(ticks[i],p,0), test = replay(ticks[i],p,1);
            printf("%u ticks pattern %d: %.1f -> %.1f us mean, %u -> %u over 1ms\n",
                ticks[i],p,(double)base.mismatch/base.pairs,(double)test.mismatch/test.pairs,
                base.motion_over_1ms,test.motion_over_1ms);
            if (p==STEADY) assert(!test.adjusted && test.mismatch==base.mismatch);
            else if (p==ALTERNATING) assert(test.over_tolerance == STREAMING_FLIP_WINDOW-1);
            else if (p==SPIKES) {
                assert(test.motion_over_1ms <= 3 && test.over_tolerance <= 3);
                assert(test.mismatch*10 < base.mismatch);
            }
            else assert(test.mismatch < base.mismatch && test.motion_over_1ms < base.motion_over_1ms);
        }
    }
}
