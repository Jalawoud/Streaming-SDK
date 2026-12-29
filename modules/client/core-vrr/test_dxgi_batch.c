// Exercise the real host validation and both policy dispatchers. Replace
// only the process boundary so the test can count and fail exchanges.
#undef NDEBUG
#include <assert.h>
#include <string.h>
#define STREAMING_REPAIR_BROKER 1
#include "../core-repair/controller.h"
#include "../pacing_broker.h"

void *streaming_vrr_session(void);
void streaming_vrr_destroy(void *);
int streaming_vrr_request(void *, const unsigned char *, size_t, void *, size_t);
int streaming_vrr_plan_repair(void *, void *, const unsigned char *, size_t, void *, size_t);
void *streaming_fsr_session(void);
void streaming_fsr_destroy(void *);
int streaming_fsr_request(void *, const void *, size_t, void *, size_t);

static void *vrr, *fsr;
static unsigned calls, pairs;
static int drop_reply;

void *streaming_sdk_start(const char *owner, const void *path) {
  assert(path && !strcmp(owner, "core.vrr") && !vrr);
  return vrr = streaming_vrr_session();
}
void streaming_sdk_stop(void *p) {
  if (p == vrr) {
    streaming_vrr_destroy(p);
    vrr = NULL;
  } else {
    assert(p == fsr);
    streaming_fsr_destroy(p);
    fsr = NULL;
  }
}
int streaming_sdk_call(void *p, const void *in, size_t size, void *out, size_t cap) {
  ++calls;
  assert(p == vrr || p == fsr);
  return p == vrr ? !streaming_vrr_request(p, in, size, out, cap) : !streaming_fsr_request(p, in, size, out, cap);
}
int streaming_sdk_call_during(void *p, const void *in, size_t size, void *out, size_t cap,
                       void (*run)(void *), void *context) {
  assert(p == vrr);
  run(context);
  return streaming_sdk_call(p, in, size, out, cap);
}

static void draw_once(void *context) {
  ++*(unsigned *)context;
}

static int shared_process = 1;
int streaming_sdk_can_batch(void *p, void *r) {
  assert(p == vrr && r == fsr);
  return shared_process;
}
int streaming_sdk_plan_repair(void *p, void *r, const void *in, size_t size, void *out, size_t cap) {
  ++calls;
  ++pairs;
  assert(p == vrr && r == fsr);
  assert(!streaming_vrr_request(p, in, size, out, cap));
  assert(!streaming_vrr_plan_repair(p, r, in, size-1, out, cap));
  assert(!streaming_vrr_plan_repair(p, r, in, size, out, cap-1));
  assert(streaming_vrr_plan_repair(p, r, in, size, out, cap));
  return drop_reply ? -1 : 0;
}

static int read_clock(uint64_t host, StreamingCaptureClock *out) {
  (void)host;
  *out = (StreamingCaptureClock){0, 10, 1};
  return 1;
}

static void line(void *context, int x, int y, int xx, int yy, uint32_t color, int stroke) {
  uint64_t *hash = context;
  *hash = (*hash*31+x)*31+y;
  *hash = (*hash*31+xx)*31+yy;
  *hash = (*hash*31+color)*31+stroke;
}
static void label(void *context, const char *text, int x, int y, uint32_t color) {
  line(context, x, y, 0, 0, color, 0);
  uint64_t *hash = context;
  while (*text) *hash = *hash*31+(unsigned char)*text++;
}

enum { FRAMES = 144 };
typedef struct {
  RepairDecision decision;
  uint64_t target, slot, graph;
  uint32_t period;
  int latch;
  StreamingDxgiPanel panel;
  char text[800];
} Observation;
static Observation reference[FRAMES+1];

static void run(int scheduled, int combined) {
  void *module = streaming_pacing_broker_load(L"core.vrr");
  assert(module);
  const StreamingPacingV1 *api = ((StreamingGetPacingV1)streaming_pacing_broker_symbol(module, "streaming_get_pacing_v1"))();
  const int32_t settings[] = {1,1000,9950,120,500,1};
  Policy *policy = api->open(120, 144, 1, scheduled, 1, 0, settings);
  assert(policy);
  api->capture_reader(policy, read_clock);
  RepairControl control = {.worker = fsr = streaming_fsr_session()};
  RepairRequest hello = {.abi = REPAIR_WIRE_V1};
  RepairDecision reply;
  assert(fsr && !streaming_sdk_call(fsr, &hello, sizeof(hello), &reply, sizeof(reply)));
  StreamingDxgiBatch unrelated = {0};
  StreamingPacingV1 copy = *api;
  streaming_pacing_bind_batch(&unrelated, &copy, policy);
  streaming_pacing_bind_batch(&unrelated, api, NULL);
  assert(!unrelated.run);
  unsigned draws = 0;
  StreamingFrameMeta first = {.tags={1, 750, 1, 0}};
  int latch;
  calls = 0;
  streaming_pacing_plan_during(&copy, policy, &first, 1000000, 1000100, &latch, draw_once, &draws);
  assert(calls == 1 && !draws);
  api->reset(policy);
  calls = 0;
  streaming_pacing_plan_during(api, policy, &first, 1000000, 1000100, &latch, draw_once, &draws);
  assert(calls == 1 && draws == 1);
  api->reset(policy);
  uint64_t previous = 0;
  unsigned proposals = 0, repairs = 0;
  for (unsigned i=1; i<=FRAMES+1; ++i) {
    const uint64_t now = 2000000 + i*1000000ULL/120;
    StreamingFrameMeta frame = {{i, UINT32_MAX-12000+i*750+(i%2 ? 80 : 0), 1, 0},
                         now-600, now-400, now-300, i==58, 0, now-1000};
    StreamingRepairScheduleV1 schedule = {now-100, 6944, 0, 0};
    StreamingDxgiDeadline deadline = {0};
    StreamingDxgiBatch batch = {
      .input.base = {.size=sizeof(StreamingDxgiRepairFrameV1), .epoch=1+(i>=95), .id=i,
                     .frame=&frame, .previous_target_us=previous, .now_us=now+130,
                     .schedule=scheduled ? &schedule : NULL},
      .decoded=now-100, .now=now, .refresh=6944, .deadline=&deadline
    };
    if (i==35 || i==95) {
      reset_control(&control);
      api->reset(policy);
    }
    if (combined) streaming_pacing_bind_batch(&batch, api, policy);
    int ready = i!=1 && i!=95;
    calls = pairs = 0;
    drop_reply = i>FRAMES;
    if (drop_reply && (!combined || !shared_process)) break;
    Observation got = {0};
    int ok = decide(&control, &batch.input.base, 500, 1920, 1080,
                    ready ? REPAIR_DXGI_READY : REPAIR_DXGI_NEW, &got.decision);
    assert(ok == !drop_reply);
    int result = ok ? !!(got.decision.flags & RUN_REPAIR) : -1;
    got.target = streaming_dxgi_finish_plan(api, policy, &batch, result, got.decision.phase, &got.latch, &schedule);
    got.slot = api->timed_slot(policy);
    got.period = schedule.source_period_us;
    assert(pairs == (combined && shared_process && ready) && calls == 2-pairs);
    if (drop_reply) {
      assert(!got.target && !got.latch && !got.period && !control.worker);
      break;
    }
    previous = got.decision.target ? got.decision.target : now+1000;
    proposals += !!got.period;
    repairs += result;
    api->prepared(policy, now-100, now+160);
    api->commit(policy, i, now+200, 1, got.latch, got.target);
    api->displayed(policy, i, now+350, now+400);
    if (i%9==0) {
      const int graph = i%18==0;
      calls = 0;
      const StreamingPacingV1 *reader = combined ? api : &copy;
      got.panel = streaming_dxgi_read_panel(reader, policy, now+420, got.text, sizeof(got.text), graph);
      StreamingPacingScore score;
      api->effective_plan(policy, &got.panel.stats);
      api->score(policy, now+420, &score);
      StreamingRepaintStats repaint = {0};
      api->repaint_stats(policy, &repaint);
      if (got.panel.defer_graph) got.panel.picture = api->capture_graph(policy, now+420);
      assert(!!got.panel.picture == graph);
      assert(combined ? calls == 1 : calls >= 2u+graph);
      if (graph) {
        // A timing poll between graph capture and drawing must leave the
        // immutable HUD picture intact. Only the explicit refresh owns it.
        calls = 0;
        StreamingDxgiPanel poll = streaming_dxgi_read_panel(reader, policy, now+510, NULL, 0, 0);
        assert(!poll.picture && !poll.have_window && calls == (combined ? 1u : 2u));
        StreamingGraphCanvas canvas = {&got.graph, label, line};
        assert(api->draw_graph(got.panel.picture, &canvas) > 0 && got.graph);
      }
    }
    if (!combined) reference[i] = got;
    else {
      const Observation *ref = &reference[i];
      assert(!memcmp(&got.decision, &ref->decision, sizeof(got.decision)));
      assert(got.target == ref->target && got.slot == ref->slot);
      assert(got.latch == ref->latch && got.period == ref->period);
      assert(!memcmp(&got.panel.stats, &ref->panel.stats, sizeof(got.panel.stats)));
      assert(!memcmp(&got.panel.capture, &ref->panel.capture, sizeof(got.panel.capture)));
      assert(!memcmp(&got.panel.window, &ref->panel.window, sizeof(got.panel.window)));
      assert(got.panel.have_window == ref->panel.have_window);
      assert(got.graph == ref->graph && !strcmp(got.text, ref->text));
    }
  }
  assert(!scheduled || (proposals && repairs));
  close_control(&control);
  api->close(policy);
  streaming_pacing_broker_unload(module);
  assert(!vrr && !fsr);
}
int main(void) {
  for (int scheduled=0; scheduled<=1; ++scheduled) {
    run(scheduled, 0);
    shared_process = 1;
    run(scheduled, 1);
    shared_process = 0;
    run(scheduled, 1);
  }
  return 0;
}
