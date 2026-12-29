// The least a video-pacing/1 plugin can be. Stands in for core.vrr in the test
// of video/pacing_plugin.rs. pacing_stack.c uses the real one.
#include "../pacing_provider.h"
#include "../provider_settings.h"
#ifdef STREAMING_TEST_PROPOSALS
#include "plugin_api.h"
static uint64_t (*read_clock)(void);
static uint64_t before_open;
int32_t streaming_bind_apis_v1(const char *contract, const StreamingCoreV1 *core,
                               const StreamingImportV1 *imports, uint32_t count) {
  (void)imports;
  if (strcmp(contract, "video-pacing/1") || count || !core || core->version != 1 ||
      core->size < sizeof(*core) || !core->frame_clock_us) return -1;
  read_clock = core->frame_clock_us;
  before_open = read_clock();
  return 0;
}
#endif

static int configured, policy;
int streaming_configure_pacing_v1(const StreamingSettingV1 *settings) { configured = streaming_setting(settings, "graph_line_width") != 0; return 0; }
static Policy *start(int a, int b, int c, int d, int e, int f, const int32_t *g) {
  (void)a; (void)b; (void)c; (void)d; (void)e; (void)f; (void)g;
#ifdef STREAMING_TEST_PROPOSALS
  if (!read_clock || read_clock() < before_open) return NULL;
#endif
  return configured ? (Policy *)&policy : 0;
}
static uint64_t plan(Policy *p, const StreamingFrameMeta *f, uint64_t d, uint64_t n, int *l) {
  (void)f; (void)d; (void)l;
#ifdef STREAMING_TEST_PROPOSALS
  if (d == 0) return 0;
  if (d == 1) return n + 39999;
#endif
  return p == (Policy *)&policy ? n + 5 : 1;
}
#ifdef STREAMING_TEST_PROPOSALS
static uint64_t proposal(Policy *p, const StreamingFrameMeta *f, uint64_t d, uint64_t n, int *l,
                         const StreamingTimingProposalV1 *t) {
  return t && t->target_us ? t->target_us : plan(p, f, d, n, l);
}
#endif
static void nothing(Policy *p) { (void)p; }
static void prepared(Policy *p, uint64_t a, uint64_t b) { (void)p; (void)a; (void)b; }
static void commit(Policy *p, uint64_t a, uint64_t b, int c, int d, uint64_t e) { (void)p; (void)a; (void)b; (void)c; (void)d; (void)e; }
static void feedback(Policy *p, uint64_t a, uint64_t b, uint32_t c, uint32_t d, uint64_t e) { (void)p; (void)a; (void)b; (void)c; (void)d; (void)e; }
static void displayed(Policy *p, uint64_t a, uint64_t b, uint64_t c) { (void)p; (void)a; (void)b; (void)c; }
static void reader(Policy *p, StreamingCaptureClockReader r) { (void)p; (void)r; }
static void capture(Policy *p, uint64_t n, StreamingCaptureStats *o) { (void)p; (void)n; (void)o; }
static void snapshot(Policy *p, uint64_t n, StreamingPolicyStats *o, char *t, size_t c) { (void)p; (void)n; (void)o; (void)t; (void)c; }
static unsigned points(Policy *p, uint64_t n, StreamingGraphFrame *o, unsigned c) { (void)p; (void)n; (void)o; (void)c; return 0; }
static const void *graph(Policy *p, uint64_t n) { (void)p; (void)n; return 0; }
static int draw(const void *g, const StreamingGraphCanvas *c) { (void)g; (void)c; return 0; }

const StreamingPacingV1 *streaming_get_pacing_v1(void) {
  static const StreamingPacingV1 table = {.version = 1, .size = sizeof(table), .open = start, .close = nothing, .reset = nothing,
    .plan = plan, .prepared = prepared, .commit = commit, .feedback = feedback, .displayed = displayed, .disjoint = nothing,
    .capture_reader = reader, .capture_stats = capture, .snapshot = snapshot, .points = points, .capture_graph = graph,
    .draw_graph = draw
#ifdef STREAMING_TEST_PROPOSALS
    , .plan_with_proposal = proposal
#endif
  };
  return &table;
}
