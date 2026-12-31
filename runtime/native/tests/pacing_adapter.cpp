// Exercise the adapter used by the viewer, not just an upstream policy replay.
#include "../pacing_provider.h"
#include "../pacing_score.h"
#include "../provider_settings.h"
#ifdef STREAMING_TEST_PACING_BROKER
#include "../../../modules/client/pacing_broker.h"
void check_worker_boundary(const StreamingPacingV1 *);
#else
#include <dlfcn.h>
#endif
#include "../windows_present_mode.h"
#include <algorithm>
#include <cassert>
#include <cstdio>
#include <deque>
#include <utility>
#include <cstring>
struct GraphLabels {
  bool score=false, counts=false, history=false, raw=false, display=false, buffer=false;
  int stroke=0;
};
static void label(void *opaque,const char *text,int,int,uint32_t) {
  auto& labels=*static_cast<GraphLabels *>(opaque);
  labels.score |= strstr(text,"Smoothness: ") && strstr(text,"Goal: 99.50%");
  labels.counts |= strstr(text,"Failed ") && strstr(text,"eligible") && strstr(text,"unavoidable excluded");
  labels.history |= strstr(text,"History ") && strstr(text,"/120 s") && strstr(text,"Tolerance 0.50 ms");
  labels.raw |= strstr(text,"Raw misses ") && strstr(text,"Display matched ");
  assert(!strstr(text,"Client timing (CPU)"));
  labels.display |= strstr(text,"Present timing issues (30s):")!=nullptr;
  labels.buffer |= strstr(text,"Buffer budget")!=nullptr;
}
static void line(void *opaque,int,int,int,int,uint32_t,int stroke) {
  auto& labels=*static_cast<GraphLabels *>(opaque);
  labels.stroke = std::max(labels.stroke, stroke);
}
static void check_display_smoothness() {
  StreamingVrr::ScoreWindow score;
  constexpr uint64_t window = 5000000;
  uint64_t now = 1;
  score.record(now,0,500,window);
  for (auto gap : {8000,8000,12000,8000})
    score.record(now += gap,gap,500,window);
  auto totals = score.snapshot(now,window);
  assert(totals.eligible == 4 && !totals.failed && !totals.worst_us);
  for (auto gap : {8500,7500,8501,7499,8000})
    score.record(now += gap,8000,500,window);
  score.breakSequence();
  score.record(now += 9000,8000,500,window);
  score.record(now += 8000,0,500,window);
  assert(!score.votesAt(now+window,window).eligible);
  totals = score.snapshot(now,window);
  assert(totals.eligible == 9 && totals.failed == 2 && totals.worst_us == 501);
  assert(totals.severity.duration_us == 76000 && totals.severity.loss_us == 2.);
  assert(streaming_severity(40000,8000,500).loss_us == 40000.);
  assert(!streaming_severity(40000,0,500).duration_us);
  assert(streaming_severity_met({50.,10000},995000));
  StreamingPolicyStats plan{};
  plan.goal_ppm = 995000;
  streaming_publish_score(&plan,&totals,{50.001,10000});
  assert(plan.quality_ppm == 994999);
  assert(!score.snapshot(now+window,window).severity.duration_us);
}
// The same 120 Hz source can be scheduled either before drawing (DXGI)
// or after issuing the draw (Wayland). Render time is already in the latter
// timestamp. Keep the compositor cutoff and spacing of a genuinely early
// picture, even when there is no more rendering to predict.
static void check_fixed_prepared(const StreamingPacingV1 *api) {
  for (bool after : {false, true}) {
    const int flags = STREAMING_FIXED_PACING | (after ? STREAMING_FIXED_PREPARED : 0);
    auto *policy = api->open(120, 120, 0, 0, 1, flags, nullptr);
    assert(policy);
    for (unsigned id = 1; id <= 65; ++id) {
      const uint64_t receive = 1000000 + id * 1000000ULL / 120;
      const uint64_t decoded = receive + 2200;
      const uint64_t ready = receive + 4400;
      StreamingFrameMeta frame = {{id, id * 750, 1, 0}, receive, receive, receive + 50, 0, 0, 0};
      int latch = 0;
      const auto target = api->plan(policy, &frame, decoded, ready, &latch);
      if (id >= 32) {
        assert(latch && target >= ready && target <= ready + 8333);
        assert(after ? target == ready : target > ready);
      }
      api->prepared(policy, decoded, ready);
      const uint64_t submit = ready + 100;
      api->commit(policy, id, submit, 1, latch, std::max(target, submit));
      if (id == 65 && after) {
        // A burst can deliver the next picture before this one is visible.
        // Its completed CPU work does not reserve the preceding refresh.
        const uint64_t early = receive + 5800;
        StreamingFrameMeta next = {{id + 1, (id + 1) * 750, 1, 0}, submit, submit, submit, 0, 0, 0};
        const auto spaced = api->plan(policy, &next, submit + 600, early, &latch);
        assert(latch && spaced >= receive + 8333 && spaced < receive + 9000);
        api->prepared(policy, submit + 600, early);
        api->commit(policy, id + 1, spaced, 1, latch, spaced);
        break;
      }
      api->displayed(policy, id, receive + 8333, receive + 8343);
    }
    api->close(policy);
  }
}

// The decoder is three frames behind the source. On recovery some source
// frames were lost, so the next original arrives with a shorter queue. It
// must not reserve refreshes for the pictures which never reached the viewer.
static void check_fixed_recovery(const StreamingPacingV1 *api, unsigned fps, bool pacing) {
  for (unsigned missing : {0u, 1u, 2u, 6u}) {
    auto *policy = api->open(fps, 120, 0, 0, 1, pacing ? STREAMING_FIXED_PACING : 0, nullptr);
    assert(policy);
    constexpr uint64_t period = 1000000/120;
    for (unsigned id=1; id<=72; ++id) {
      const unsigned skip = id >= 65 ? missing : 0;
      const unsigned source = id + skip;
      const uint64_t receive = 1000000 + source * 1000000ULL / fps;
      const uint64_t decode = receive + (3 - std::min(skip, 3u)) * 1000000ULL / fps;
      const uint64_t ready = decode+6000;
      StreamingFrameMeta frame = {{source,source * (90000/fps),1,0},receive,receive,decode,0,0,0};
      int latch = 0;
      const auto target = api->plan(policy,&frame,decode+2000,ready,&latch);
      if (id >= 64) {
        assert(latch && target >= ready && target <= ready+period);
        if (!pacing) assert(target == ready);
        if (pacing && fps == 120 && (id == 64 || !missing)) assert(target > ready);
      }
      api->prepared(policy,decode+2000,ready);
      const uint64_t submit = ready+100;
      api->commit(policy,id,submit,1,latch,std::max(target,submit));
      api->displayed(policy,id,decode+period,decode+period+10);
    }
    api->close(policy);
  }
}

int main(int argc, char **argv) {
  check_display_smoothness();
  assert(argc == 2);
#ifdef STREAMING_TEST_PACING_BROKER
  void *module = streaming_pacing_broker_load(argv[1]);
  assert(module);
  auto symbol = streaming_pacing_broker_symbol;
#else
  void *module = dlopen(argv[1], RTLD_NOW | RTLD_LOCAL);
  if (!module) { std::fprintf(stderr, "%s\n", dlerror()); return 1; }
  auto symbol = dlsym;
#endif
  const auto query = reinterpret_cast<StreamingGetPacingV1>(symbol(module, "streaming_get_pacing_v1"));
  assert(query);
  const auto configure = reinterpret_cast<StreamingConfigurePacingV1>(symbol(module, "streaming_configure_pacing_v1"));
  const StreamingSettingV1 wide[]={{"graph_line_width","4"},{}};
  const StreamingSettingV1 normal[]={{"graph_line_width","2"},{}};
  const StreamingSettingV1 badWidth[]={{"graph_line_width","40"},{}};
  assert(configure && configure(badWidth) != 0 && configure(wide) == 0);
  const StreamingPacingV1 *api = query();
  assert(streaming_pacing_compatible(api));
  auto bad = *api; bad.version++; assert(!streaming_pacing_compatible(&bad));
  assert(streaming_pacing_has_capture_window(api));
  assert(api->size>=sizeof(StreamingPacingV1) && api->effective_plan);
  assert(streaming_pacing_has_timed_ready(api));
  assert(streaming_pacing_has_intended_interval(api));
  assert(streaming_pacing_has_timed_slot(api));
  bad = *api; bad.size = offsetof(StreamingPacingV1,timed_slot);
  assert(streaming_pacing_has_intended_interval(&bad) && !streaming_pacing_has_timed_slot(&bad));
  bad = *api; bad.size = offsetof(StreamingPacingV1,intended_interval);
  assert(streaming_pacing_has_timed_ready(&bad) && !streaming_pacing_has_intended_interval(&bad));
  bad = *api; bad.size = offsetof(StreamingPacingV1,timed_ready);
  assert(streaming_pacing_compatible(&bad) && !streaming_pacing_has_timed_ready(&bad));
  bad = *api; bad.size = offsetof(StreamingPacingV1,effective_plan);
  assert(streaming_pacing_compatible(&bad));
  StreamingPolicyStats legacy{}; legacy.applied_us = 123;
  streaming_pacing_effective_plan(&bad,nullptr,&legacy);
  assert(legacy.applied_us==123);
  assert(streaming_pacing_has_proposal(api));
  bad = *api; bad.size = offsetof(StreamingPacingV1,plan_with_proposal);
  assert(streaming_pacing_compatible(&bad) && streaming_pacing_has_capture_window(&bad) && !streaming_pacing_has_proposal(&bad));
  bad = *api; bad.plan_with_proposal = nullptr;
  assert(streaming_pacing_compatible(&bad) && !streaming_pacing_has_proposal(&bad));
  bad = *api; bad.size = offsetof(StreamingPacingV1,capture_stats_with_window);
  assert(streaming_pacing_compatible(&bad) && !streaming_pacing_has_capture_window(&bad) && !streaming_pacing_has_proposal(&bad));
  --bad.size; assert(!streaming_pacing_compatible(&bad));
  bad = *api; bad.capture_stats_with_window = nullptr;
  assert(streaming_pacing_compatible(&bad) && !streaming_pacing_has_capture_window(&bad));
  bad = *api; bad.commit = nullptr; assert(!streaming_pacing_compatible(&bad));
  assert(streaming_present_mode(0, 0, 1, 116, 120, 1, 1, 1, 1) == STREAMING_DXGI_FIXED);
  assert(streaming_present_mode(1, 0, 1, 116, 120, 1, 1, 1, 1) == STREAMING_COMPOSITION_VRR);
  assert(streaming_present_mode(1, 0, 1, 120, 120, 1, 1, 1, 1) == STREAMING_DXGI_VRR_GUARDED);
  assert(streaming_present_mode(1, 0, 0, 116, 120, 1, 1, 0, 1) == STREAMING_DXGI_VRR_TEARING);
  assert(streaming_present_mode(1, 0, 0, 120, 120, 1, 1, 1, 1) == STREAMING_DXGI_VRR_TEARING);
  assert(streaming_present_mode(1, 0, 0, 116, 120, 0, 1, 1, 1) == STREAMING_DXGI_FIXED);
  assert(streaming_present_mode(1, 0, 1, 116, 120, 1, 0, 1, 1) == STREAMING_DXGI_FIXED);
  assert(streaming_present_mode(0, 1, 1, 116, 120, 0, 1, 0, 1) == STREAMING_COMPOSITION_FIXED);
  assert(streaming_present_mode(0, 1, 1, 120, 120, 1, 1, 1, 1) == STREAMING_COMPOSITION_FIXED);
  assert(streaming_present_mode(0, 1, 1, 121, 120, 1, 1, 1, 1) == STREAMING_DXGI_FIXED);
  assert(streaming_present_mode(0, 1, 0, 116, 120, 1, 1, 1, 1) == STREAMING_DXGI_FIXED);
  assert(streaming_present_mode(0, 1, 1, 116, 120, 1, 0, 1, 1) == STREAMING_DXGI_FIXED);
  assert(streaming_present_mode(0, 1, 1, 116, 120, 1, 1, 1, 0) == STREAMING_DXGI_FIXED);
  assert(streaming_present_mode(1, 1, 1, 116, 120, 0, 1, 0, 1) == STREAMING_COMPOSITION_FIXED);
  assert(streaming_present_mode(1, 1, 1, 120, 120, 1, 1, 0, 1) == STREAMING_COMPOSITION_FIXED);
  assert(streaming_present_mode(1, 1, 1, 116, 120, 0, 1, 0, 0) == STREAMING_DXGI_FIXED);
  assert(streaming_present_mode(1, 1, 1, 116, 120, 1, 0, 1, 1) == STREAMING_DXGI_FIXED);
  assert(streaming_present_mode(1, 1, 1, 116, 120, 1, 1, 1, 1) == STREAMING_COMPOSITION_VRR);
  assert(!streaming_mode_uses_vrr(STREAMING_COMPOSITION_FIXED));
  assert(streaming_mode_uses_vrr(STREAMING_COMPOSITION_VRR));
  assert(streaming_present_mode(1, 1, 1, 120, 120, 1, 1, 1, 1) == STREAMING_DXGI_VRR_GUARDED);
  assert(streaming_present_mode(1, 1, 0, 116, 120, 1, 1, 1, 1) == STREAMING_DXGI_VRR_TEARING);
  assert(streaming_present_mode(1, 1, 1, 116, 120, 1, 1, 1, 0) == STREAMING_DXGI_VRR_GUARDED);
  assert(streaming_ullm_rate_limit_hz(1, 1, 1, 144, 144, 1, 1, 1) == 144);
  assert(streaming_ullm_rate_limit_hz(1, 1, 1, 144, 120, 1, 1, 1) == 120);
  assert(!streaming_ullm_rate_limit_hz(1, 1, 1, 138, 144, 1, 1, 1));
  assert(!streaming_ullm_rate_limit_hz(1, 1, 1, 144, 0, 1, 1, 1));
  assert(!streaming_ullm_rate_limit_hz(1, 1, 1, 144, 144, 1, 0, 1));
  assert(!streaming_ullm_rate_limit_hz(1, 1, 1, 144, 144, 1, 1, 0));
  assert(!streaming_ullm_rate_limit_hz(1, 1, 1, 144, 144, 0, 1, 1));
  assert(!streaming_ullm_rate_limit_hz(1, 1, 0, 144, 144, 1, 1, 1));
  assert(!streaming_ullm_rate_limit_hz(1, 0, 1, 144, 144, 1, 1, 1));
  assert(!streaming_ullm_rate_limit_hz(0, 1, 1, 144, 144, 1, 1, 1));
  // Exercise millisecond budgets below and above the legacy frame bounds.
  // A change in measured source cadence must not scale the configured cap.
  for (int fps : {30,60,116,157,240,360}) for (int ms : {1,4,5,8,9,16,17,50}) {
    const int32_t profile[] = {1,ms*fps,9900,120,500,1};
    auto *policy = api->open(fps,fps+8,1,1,1,STREAMING_FIXED_BUFFER_TIME,profile);
    assert(policy);
    for (unsigned i=0; i<120; ++i) {
      const uint64_t time = 2000000ULL + i*1100000ULL/fps;
      StreamingFrameMeta m = {{i,99000*i/unsigned(fps),1,0},time-300,time,time+100,0,0};
      int latch;
      auto target = api->plan(policy,&m,time+200,time+210,&latch);
      api->prepared(policy,time+210,time+300);
      api->commit(policy,i+1,time+400,1,0,target);
      auto flip = std::max(time+420,target);
      api->displayed(policy,i+1,flip,flip+50);
      StreamingPolicyStats stats{};
      api->snapshot(policy,flip+50,&stats,nullptr,0);
      // At high FPS the independent decoder queue ceiling can be tighter.
      const uint64_t expected = 1000ULL*ms;
      assert(stats.cap_us && stats.cap_us<=expected);
      if (i>=2 && (ms<=8 || (ms<=17 && fps<=157))) assert(stats.cap_us==expected);
      assert(stats.applied_us<=stats.cap_us && stats.goal_ppm==990000);
    }
    api->close(policy);
  }
  int32_t settings[] = {1,1000,9950,120,500,1};
  Policy *p=api->open(60,120,1,1,1,0,settings); assert(p);
  uint64_t maxBudget=0,maxEvaluated=0,maxIntervals=0,now=0;
  for (unsigned pass=0;pass<2;pass++) {
    api->reset(p);
    for(unsigned i=0;i<2400;i++) {
      uint64_t slot=2000000ULL+uint64_t(i)*1000000/60;
      uint64_t arrive=slot+(i%7==0 ? 5500 : 0);
      StreamingFrameMeta m={{i,0xffff0000U+1500*i,1,0},0,0,0,0,0};
      if(pass) {m.receive_us=arrive-300; m.reassembled_us=arrive; m.decode_submit_us=arrive+100;}
      now=arrive+1200;
      int latch; uint64_t target=api->plan(p,&m,now,now+10,&latch);
      api->prepared(p,now+10,now+100);
      api->commit(p,i+1,now+200,1,0,target);
      { // Feed matched timestamps, including the first two frames.
        auto display=std::max(now+220,target);
        api->displayed(p,i+1,display,display+50);
      }
      StreamingPolicyStats s{}; api->snapshot(p,std::max(now+300,target+50),&s,nullptr,0);
      assert(s.applied_us<=s.cap_us && s.goal_ppm==995000);
      assert(!s.samples); // production VRR18 learns from intervals, not producer percentiles
      if (pass) {maxBudget=std::max(maxBudget,s.applied_us); maxEvaluated=std::max(maxEvaluated,s.evaluated_us); maxIntervals=std::max(maxIntervals,s.present_intervals); }
    }
  }
  StreamingGraphFrame pts[64]{}; assert(api->points(p,now,pts,64)==64);
  assert(pts[63].frame==2400 && pts[63].display_interval_us && (pts[63].valid&2));
  std::printf("Jitter replay: %llu us evaluated, %llu present intervals, peak applied buffer %llu us\n",(unsigned long long)maxEvaluated,(unsigned long long)maxIntervals,(unsigned long long)maxBudget);
  assert(maxEvaluated>30000000 && maxIntervals>0 && maxBudget>0);
  GraphLabels labels; StreamingGraphCanvas canvas{&labels,label,line};
  // Configuring the next open cannot alter an existing policy's picture.
  assert(configure(normal) == 0);
  assert(api->draw_graph(api->capture_graph(p,now),&canvas)==582);
  assert(labels.stroke == 4);
  assert(labels.score && labels.counts && labels.history && labels.raw && labels.display && labels.buffer);
  api->reset(p); StreamingPolicyStats empty{}; api->snapshot(p,now,&empty,nullptr,0);
  assert(!empty.active && !api->points(p,now,pts,64)); api->close(p);
  check_fixed_recovery(api, 120, true);
  check_fixed_recovery(api, 120, false);
  check_fixed_recovery(api, 60, true);
  check_fixed_prepared(api);
  // Run through the viewer ABI: scheduled fixed refresh must assign distinct
  // windows on the actual display grid even with patterned decoder jitter.
  const int legacyLow[6]={0,500,9900,60,250,0}, legacyHigh[6]={0,4000,9995,300,2000,1};
  const int fallback[6]={1,4000,9995,300,2000,1}; // VRR requested but display not capable
  const int *profiles[]={nullptr,legacyLow,legacyHigh,fallback};
  uint64_t reference[300]{}; StreamingPolicyStats snapshots[300]{};
  for(unsigned profile=0;profile<4;++profile) {
    p=api->open(120,120,0,1,1,1,profiles[profile]); assert(p);
    constexpr uint64_t period=8333, origin=2000000;
    uint64_t previous=0;
    for (unsigned i=0;i<300;++i) {
      auto frame=origin+i*period;
      now=frame+(i%7==0 ? 3100 : 150);
      StreamingFrameMeta m={{i,750*i,1,0},now-150,now-125,now-100,0,0};
      int latch; auto target=api->plan(p,&m,now,now+10,&latch);
      if(i>25) {
        assert((target-origin+period/3)%period==0);
        assert(target==previous+period);
      }
      api->prepared(p,now+10,now+100); api->commit(p,i+1,now+200,1,0,target);
      api->displayed(p,i+1,frame+period,frame+period+50);
      StreamingPolicyStats s{}; api->snapshot(p,std::max(now+300,target+50),&s,nullptr,0);
      assert(s.active && !s.goal_ppm && !s.tolerance_us && s.applied_us<=s.cap_us);
      if(!profile) {reference[i]=target;snapshots[i]=s;}
      else {assert(reference[i]==target);assert(!std::memcmp(&snapshots[i],&s,sizeof(s)));}
      previous=target;
    }
    api->close(p);
  }
  // A requested VRR profile must not disable the handoff when the renderer
  // actually qualified fixed-refresh ULLM instead.
  for (const int *profile : {static_cast<const int *>(nullptr), fallback + 0}) {
    p=api->open(120,120,0,1,1,STREAMING_FIXED_ONE_PENDING,profile); assert(p);
    StreamingFrameMeta meta={{1,750,1,0},0,0,0,0,0};
    int latch;
    assert(api->plan(p,&meta,2000000,2000010,&latch)==0);
    api->close(p);
  }
  // The display reference follows host gaps plus intentional retiming.
  // A later enqueue must never become the next frame's reference.
  for (int smooth : {0,1}) {
    int options[] = {1,4000,9950,120,500,smooth};
    p = api->open(116,120,1,1,1,0,options);
    assert(p && !api->intended_interval(p) && !api->timed_slot(p));
    uint64_t previousSlot = 0;
    uint32_t ticks = 0;
    for (unsigned i=1; i<=105; ++i) {
      const unsigned step = i==101 ? 945 : i==103 ? 1550 : 776;
      ticks += step;
      const uint64_t at = 2000000ULL + ticks*100/9;
      StreamingFrameMeta m = {{i,ticks,1,0},at,at+3000,at+3010,0,0};
      int latch;
      auto slot = api->plan(p,&m,at+4000,at+4001,&latch);
      auto reference = api->timed_slot(p);
      api->prepared(p,at+4001,at+4200);
      api->commit(p,i,at+4300,1,latch,slot + (i==101 ? 2000 : 0));
      const auto intended = api->intended_interval(p);
      if (i>10) assert(reference && previousSlot && reference-previousSlot==intended);
      previousSlot = reference;
      if (i==101) assert(smooth ? intended>=10000 && intended<10500 : intended==10500);
      if (i==103) assert(intended>=17221 && intended<=17223);
    }
    api->reset(p);
    assert(!api->intended_interval(p) && !api->timed_slot(p));
    api->close(p);
  }
#ifdef STREAMING_TEST_PACING_BROKER
  check_worker_boundary(api);
  streaming_pacing_broker_unload(module);
#else
  dlclose(module);
#endif
}
