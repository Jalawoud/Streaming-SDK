// Loads video-pacing/1. A sole package can expose its table directly. A
// plugin that supports another one can leave functions out.
// Then the presenter gets a joint table, where each call goes to the first
// plugin that has it. The presenter alone still enforces the final deadline
// and presents.
#include "../../client/include/pacing_provider.h"
#include "../../client/include/provider_settings.h"
#include "../../client/include/support_provider.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
// The host passes only an absolute artifact path resolved from its package slot.
// In particular, never resolve dependencies via CWD or the user's PATH.
static void *module_open(const void *path) {
  return LoadLibraryExW(path, NULL, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR |
      LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
}
static uintptr_t module_find(void *m, const char *name) { return (uintptr_t)GetProcAddress(m, name); }
static void module_close(void *m) { FreeLibrary(m); }
static unsigned long module_error(void) { return GetLastError(); }
#else
#include <dlfcn.h>
static void *module_open(const void *path) { return dlopen(path, RTLD_NOW | RTLD_LOCAL); }
static uintptr_t module_find(void *m, const char *name) { return (uintptr_t)dlsym(m, name); }
static void module_close(void *m) { dlclose(m); }
static unsigned long module_error(void) { return 0; }
#endif

enum { LAYERS = 16, SLOTS = sizeof(StreamingPacingV1) / sizeof(void *), NOBODY = 255 };
_Static_assert(sizeof(void *) == 8, "a table is one header word and then pointers");
#define SLOT(field) (offsetof(StreamingPacingV1, field) / sizeof(void *))

// Private Rust bridge, front first.
typedef struct {
  const char *id, *version;
  const void *path; // wchar_t on Windows
  const StreamingSettingV1 *settings;
  uint32_t next;    // bit i: it calls layer i itself
  uint32_t answers; // takes over what the ones before it leave out
} PacingLayer;

// Process-local alternative to a library path for one layer. Only the
// embedding app can supply these callbacks, never a binding on disk.
typedef struct {
  uint32_t index;
  StreamingGetPacingV1 get;
  StreamingConfigurePacingV1 configure;
} PacingOwner;

// The application supplies one static broker for the entire isolated stack.
// Never mix its opaque handles with platform library handles.
typedef struct {
  void *(*load)(const void *);
  void *(*symbol)(void *, const char *);
  void (*unload)(void *);
} PacingBroker;

// Optional trusted planner for isolated wrapper layers. Existing one-owner
// embedders keep their original broker ABI and cannot opt in accidentally.
typedef struct {
  const uint8_t *data;
  size_t size;
} PacingBindings;
typedef struct {
  int (*resolve)(const void *, const char *, const char *, const StreamingSettingV1 *,
                 const uint8_t *, size_t, uint64_t (*clock)(void), StreamingPacingAdjustmentV1 *);
  int (*bind)(void *, const uint8_t *, size_t, uint64_t (*clock)(void));
  uint64_t (*clock)(void);
  uint64_t (*epoch)(void);
} PacingAdjustments;

typedef struct {
  StreamingPacingV1 api;
  const StreamingPacingV1 *table; // api, or the only plugin's own
  uint32_t count, off;
  int active;
  const PacingBroker *broker;
  const PacingAdjustments *adjustments;
  uint64_t epoch;
  uint32_t delay;
  uint8_t at[SLOTS];
  struct {
    void *module;
    const StreamingPacingV1 *api;
    StreamingSupportV1 support;
    char *id, *version;
    uint32_t next, answers;
  } layer[LAYERS];
} PacingStack;

typedef struct {
  PacingStack *stack;
  Policy *own[LAYERS];
  StreamingSupportedV1 lent[LAYERS][LAYERS];
} Session;

// open() has no context argument. A process has one presenter, so one stack.
static PacingStack *loaded;

static const void *entry(const StreamingPacingV1 *api, unsigned slot) {
  const void *f = NULL;
  if (api && api->size >= (slot + 1) * sizeof(f)) memcpy(&f, (const char *)api + slot * sizeof(f), sizeof(f));
  return f;
}

#define CALL(field, ...) \
  const Session *s = (const Session *)p; \
  const unsigned i = s->stack->at[SLOT(field)]; \
  return s->stack->layer[i].api->field(s->own[i], ##__VA_ARGS__)
static uint64_t adjust(const PacingStack *s, uint64_t base, uint64_t now, const StreamingTimingProposalV1 *proposal) {
  if (!s->delay || !base || s->epoch != s->adjustments->epoch() ||
      (proposal && proposal->size >= sizeof(*proposal) && base == proposal->target_us) ||
      base > UINT64_MAX - s->delay) return base;
  uint64_t target = base + s->delay;
  return target > now && target - now > STREAMING_PACING_HORIZON_US ? base : target;
}
static uint64_t s_plan(Policy *p, const StreamingFrameMeta *f, uint64_t d, uint64_t n, int *l) {
  const Session *s = (const Session *)p;
  const unsigned i = s->stack->at[SLOT(plan)];
  return adjust(s->stack, s->stack->layer[i].api->plan(s->own[i], f, d, n, l), n, NULL);
}
static void s_prepared(Policy *p, uint64_t a, uint64_t b) { CALL(prepared, a, b); }
static void s_commit(Policy *p, uint64_t id, uint64_t t, int a, int b, uint64_t c) { CALL(commit, id, t, a, b, c); }
static void s_feedback(Policy *p, uint64_t a, uint64_t b, uint32_t c, uint32_t d, uint64_t e) { CALL(feedback, a, b, c, d, e); }
static void s_displayed(Policy *p, uint64_t a, uint64_t b, uint64_t c) { CALL(displayed, a, b, c); }
static void s_disjoint(Policy *p) { CALL(disjoint); }
static void s_capture_reader(Policy *p, StreamingCaptureClockReader r) { CALL(capture_reader, r); }
static void s_capture_stats(Policy *p, uint64_t n, StreamingCaptureStats *o) { CALL(capture_stats, n, o); }
static void s_snapshot(Policy *p, uint64_t n, StreamingPolicyStats *o, char *t, size_t c) { CALL(snapshot, n, o, t, c); }
static unsigned s_points(Policy *p, uint64_t n, StreamingGraphFrame *o, unsigned c) { CALL(points, n, o, c); }
static const void *s_capture_graph(Policy *p, uint64_t n) { CALL(capture_graph, n); }
static int s_capture_stats_with_window(Policy *p, uint64_t n, StreamingCaptureStats *o, StreamingCaptureWindow *w) { CALL(capture_stats_with_window, n, o, w); }
static uint64_t s_plan_with_proposal(Policy *p, const StreamingFrameMeta *f, uint64_t d, uint64_t n, int *l, const StreamingTimingProposalV1 *t) {
  const Session *s = (const Session *)p;
  const unsigned i = s->stack->at[SLOT(plan_with_proposal)];
  return adjust(s->stack, s->stack->layer[i].api->plan_with_proposal(s->own[i], f, d, n, l, t), n, t);
}
static void s_gpu_service(Policy *p, uint64_t a, uint64_t b, uint64_t c) { CALL(gpu_service, a, b, c); }
static uint64_t s_queue_horizon(Policy *p, uint64_t n) { CALL(queue_horizon, n); }
static void s_repaint_stats(Policy *p, StreamingRepaintStats *o) { CALL(repaint_stats, o); }
static int s_repair_needed(Policy *p) { CALL(repair_needed); }
static void s_effective_plan(Policy *p, StreamingPolicyStats *o) { CALL(effective_plan, o); }
static int s_score(Policy *p, uint64_t n, StreamingPacingScore *o) { CALL(score, n, o); }
static void s_timed_ready(Policy *p, uint64_t a, uint64_t b, uint64_t c, uint64_t d, uint64_t e) { CALL(timed_ready, a, b, c, d, e); }
static uint64_t s_intended_interval(Policy *p) { CALL(intended_interval); }
static uint64_t s_timed_slot(Policy *p) { CALL(timed_slot); }
static int32_t s_setting(Policy *p, const char *key, const char *value) { CALL(apply_setting, key, value); }
static int32_t s_detail(Policy *p, StreamingPacingDetailV1 *d) { CALL(detail, d); }

static void s_reset(Policy *p) {
  const Session *s = (const Session *)p;
  for (uint32_t i = 0; i < s->stack->count; ++i)
    if (s->own[i]) s->stack->layer[i].api->reset(s->own[i]);
}
static void s_close(Policy *p) {
  Session *s = (Session *)p;
  for (uint32_t i = 0; i < s->stack->count; ++i)
    if (s->own[i]) s->stack->layer[i].api->close(s->own[i]);
  s->stack->active = 0;
  free(s);
}

static Policy *s_open(int, int, int, int, int, int, const int32_t *);
static const StreamingPacingV1 JOINT = {
  1, sizeof(StreamingPacingV1), s_open, s_close, s_reset, s_plan, s_prepared, s_commit, s_feedback, s_displayed,
  s_disjoint, s_capture_reader, s_capture_stats, s_snapshot, s_points, s_capture_graph, NULL,
  s_capture_stats_with_window, s_plan_with_proposal, s_gpu_service, s_queue_horizon, s_repaint_stats,
  s_repair_needed, s_effective_plan, s_score, s_timed_ready, s_intended_interval, s_timed_slot, s_detail, s_setting
};

// Find who has each function. False if something required is missing.
static int assign(PacingStack *s) {
  memset(&s->api, 0, sizeof(s->api));
  s->api.version = 1;
  s->api.size = sizeof(s->api);
  memset(s->at, NOBODY, sizeof(s->at));
  for (unsigned slot = SLOT(open); slot < SLOTS; ++slot)
    for (uint32_t i = 0; i < s->count && s->at[slot] == NOBODY; ++i)
      if (!(s->off & 1u << i) && s->layer[i].answers && entry(s->layer[i].api, slot)) s->at[slot] = (uint8_t)i;
  // The host prefers these to the ordinary function. One from further back
  // would go around the plugin that replaced that function.
  if (s->at[SLOT(plan_with_proposal)] > s->at[SLOT(plan)]) s->at[SLOT(plan_with_proposal)] = NOBODY;
  if (s->count != 1) s->at[SLOT(apply_setting)] = NOBODY;
  if (s->at[SLOT(detail)] != s->at[SLOT(commit)]) s->at[SLOT(detail)] = NOBODY;
  if (s->at[SLOT(capture_stats_with_window)] > s->at[SLOT(capture_stats)])
    s->at[SLOT(capture_stats_with_window)] = NOBODY;
  for (unsigned slot = SLOT(open); slot < SLOTS; ++slot)
    if (s->at[slot] != NOBODY) memcpy((char *)&s->api + slot * sizeof(void *),
                                      (const char *)&JOINT + slot * sizeof(void *), sizeof(void *));
  // Takes the captured graph instead of a policy, so it is not wrapped.
  if (s->at[SLOT(draw_graph)] != NOBODY) s->api.draw_graph = s->layer[s->at[SLOT(draw_graph)]].api->draw_graph;
  // Keep the active-policy guard even for a linked default on its own.
  s->table = s->count == 1 && !s->off && s->layer[0].answers && s->layer[0].module
    ? s->layer[0].api : &s->api;
  return streaming_pacing_compatible(s->table);
}

static Policy *s_open(int fps, int refresh, int adaptive, int scheduled, int vsync, int fixed, const int32_t *settings) {
  PacingStack *stack = loaded;
  if (!stack || stack->active) return NULL;
  Session *s = calloc(1, sizeof(*s));
  if (!s) return NULL;
  s->stack = stack;
  stack->active = 1;
  // The ones behind first. The front may use them from its own open.
  for (uint32_t i = stack->count; i--;) {
    if (stack->off & 1u << i) continue;
    if (stack->adjustments && stack->layer[i].next) {
      if (stack->layer[i].next & stack->off) stack->off |= 1u << i;
      continue; // The worker returned a plan at load, never a policy pointer.
    }
    uint32_t lent = 0;
    for (uint32_t j = 0; j < stack->count; ++j)
      if (stack->layer[i].next & 1u << j && s->own[j])
        s->lent[i][lent++] = (StreamingSupportedV1){sizeof(StreamingSupportedV1), stack->layer[j].id, "video-pacing/1",
          stack->layer[j].version, stack->layer[j].api, s->own[j]};
    if (!lent || !stack->layer[i].support("video-pacing/1", s->lent[i], lent))
      s->own[i] = stack->layer[i].api->open(fps, refresh, adaptive, scheduled, vsync, fixed, settings);
    if (!s->own[i]) stack->off |= 1u << i;
  }
  if (assign(stack)) return (Policy *)s;
  s_close((Policy *)s);
  return NULL;
}

void ml_pacing_free(PacingStack *s) {
  if (!s) return;
  for (uint32_t i = 0; i < s->count; ++i) {
    if (s->layer[i].module) {
      if (s->broker) s->broker->unload(s->layer[i].module);
      else module_close(s->layer[i].module);
    }
    free(s->layer[i].id);
    free(s->layer[i].version);
  }
  if (loaded == s) loaded = NULL;
  free(s);
}

static char *copy(const char *text) {
  if (!text) return NULL;
  size_t n = strlen(text) + 1;
  char *out = malloc(n);
  return out ? memcpy(out, text, n) : NULL;
}

static uintptr_t lookup(const PacingStack *s, uint32_t index, const char *name) {
  void *module = s->layer[index].module;
  if (!module) return 0; // Linked owner, or layer unavailable.
  if (s->broker) return (uintptr_t)s->broker->symbol(module, name);
  return module_find(module, name);
}

// error receives the first problem, also when the others carry on without it.
PacingStack *ml_pacing_load_adjusted(const PacingLayer *layers, uint32_t count, char *error, size_t size,
                                    const PacingOwner *owner, const PacingBroker *broker,
                                    const PacingAdjustments *adjustments, const PacingBindings *bindings) {
  if (!error || !size) return NULL;
  *error = 0;
  if (loaded || !layers || !count || count > LAYERS ||
      (broker && (owner || !broker->load || !broker->symbol || !broker->unload)) ||
      (owner && (owner->index >= count || !owner->get || layers[owner->index].next))) {
    snprintf(error, size, "%s", loaded ? "a pacing stack is already loaded" : "invalid pacing layers");
    return NULL;
  }
  // Only a simple chain of directly selected wrappers and one independent
  // planner. Never exchange support callbacks or raw tables between processes.
  if (adjustments && (!broker || !bindings || !adjustments->resolve || !adjustments->epoch ||
                      !adjustments->bind || !adjustments->clock || count > 4)) {
    snprintf(error, size, "invalid isolated pacing adjustment stack");
    return NULL;
  }
  for (uint32_t i = 0; broker && i < count; ++i) {
    int wrapper = i + 1 < count;
    if (layers[i].id && (layers[i].answers || !wrapper) &&
        (wrapper ? adjustments && layers[i].next == (1u << (i + 1)) : !layers[i].next) &&
        (!strncmp(layers[i].id, "core.vrr.", 9) || (!wrapper && !strcmp(layers[i].id, "core.vrr"))))
      continue;
    snprintf(error, size, "no SDK worker for this video-pacing/1 selection");
    return NULL;
  }
  PacingStack *s = calloc(1, sizeof(*s));
  if (!s) {
    snprintf(error, size, "could not allocate pacing stack");
    return NULL;
  }
  s->broker = broker;
  s->adjustments = adjustments;
  if (adjustments) s->epoch = adjustments->epoch();
  s->count = count;
  for (uint32_t index = 0; index < count; ++index) {
    // Resolve isolated wrappers from the inside out. A missing dependency
    // cannot contribute a granted identity or an adjustment.
    uint32_t i = adjustments ? count - 1 - index : index;
    const char *problem = NULL;
    unsigned long code = 0;
    s->layer[i].id = copy(layers[i].id);
    s->layer[i].version = copy(layers[i].version);
    const int linked = owner && owner->index == i;
    if (!s->layer[i].id || (layers[i].version && !s->layer[i].version) || linked != !layers[i].path) {
      snprintf(error, size, "invalid pacing source or metadata");
      ml_pacing_free(s);
      return NULL;
    }
    s->layer[i].next = layers[i].next;
    s->layer[i].answers = layers[i].answers;
    if (adjustments && layers[i].next) {
      StreamingPacingAdjustmentV1 plan = {0};
      const PacingLayer *next = &layers[i + 1];
      if (!(s->off & layers[i].next) && s->epoch == adjustments->epoch() &&
          adjustments->resolve(layers[i].path, next->id, next->version, layers[i].settings,
                               bindings[i].data, bindings[i].size, adjustments->clock, &plan) == 1 &&
          plan.size == sizeof(plan) && plan.delay_us <= STREAMING_PACING_MAX_DELAY_US - s->delay &&
          s->epoch == adjustments->epoch()) {
        s->delay += plan.delay_us;
      } else {
        s->off |= 1u << i;
        if (!*error) snprintf(error, size, "%s: no valid isolated pacing adjustment", layers[i].id);
      }
      continue;
    }
    void *module = s->layer[i].module = linked ? NULL :
      broker ? broker->load(layers[i].path) : module_open(layers[i].path);
    if (!linked && !module) {
      problem = broker ? "could not start the SDK pacing worker" : "could not load the library";
      if (!broker) code = module_error();
    } else if (adjustments && strcmp(layers[i].id, "core.vrr") &&
               (s->epoch != adjustments->epoch() ||
                adjustments->bind(module, bindings[i].data, bindings[i].size, adjustments->clock) != 1 ||
                s->epoch != adjustments->epoch())) {
      problem = "did not accept isolated API bindings";
    } else {
      StreamingGetPacingV1 query = linked ? owner->get : (StreamingGetPacingV1)lookup(s, i, "streaming_get_pacing_v1");
      const StreamingPacingV1 *api = s->layer[i].api = query ? query() : NULL;
      if (!linked) s->layer[i].support = (StreamingSupportV1)lookup(s, i, "streaming_support_v1");
      // Only a plugin with others behind it may leave functions out.
      if (!api || api->version != 1 || !entry(api, SLOT(open)) || !entry(api, SLOT(close)) || !entry(api, SLOT(reset)) ||
          !entry(api, SLOT(capture_graph)) != !entry(api, SLOT(draw_graph)) ||
          (!layers[i].next && !streaming_pacing_compatible(api)))
        problem = "has no compatible video-pacing/1 table";
      else if (layers[i].next && !s->layer[i].support)
        problem = "supports other plugins but does not export streaming_support_v1";
      else if (layers[i].settings) {
        StreamingConfigurePacingV1 configure = linked ? owner->configure :
          (StreamingConfigurePacingV1)lookup(s, i, "streaming_configure_pacing_v1");
        if (!configure || configure(layers[i].settings)) problem = "did not accept its pacing settings";
      }
    }
    if (!problem) continue;
    s->off |= 1u << i;
    if (!*error) snprintf(error, size, code ? "%s: %s (error %lu)" : "%s: %s", layers[i].id, problem, code);
  }
  if (!assign(s)) {
    if (!*error) snprintf(error, size, "%s: leaves out functions that nobody behind it has", layers[0].id);
    ml_pacing_free(s);
    return NULL;
  }
  return loaded = s;
}

PacingStack *ml_pacing_load_with_broker(const PacingLayer *layers, uint32_t count, char *error, size_t size,
                                       const PacingOwner *owner, const PacingBroker *broker) {
  return ml_pacing_load_adjusted(layers, count, error, size, owner, broker, NULL, NULL);
}

PacingStack *ml_pacing_load_with_owner(const PacingLayer *layers, uint32_t count, char *error, size_t size,
                                       const PacingOwner *owner) {
  return ml_pacing_load_with_broker(layers, count, error, size, owner, NULL);
}

PacingStack *ml_pacing_load(const PacingLayer *layers, uint32_t count, char *error, size_t size) {
  return ml_pacing_load_with_owner(layers, count, error, size, NULL);
}

const StreamingPacingV1 *ml_pacing_table(const PacingStack *s) { return s->table; }
// Which layers are off. Look again after the table's open.
uint32_t ml_pacing_off(const PacingStack *s) { return s->off; }
// The one whose plan runs. Its separate playout exports are an alternative to
// plan, so the host must not take those from anyone else.
uint32_t ml_pacing_planner(const PacingStack *s) {
  if (s->adjustments && s->delay)
    for (uint32_t i = 0; i + 1 < s->count; ++i)
      if (!(s->off & 1u << i)) return i;
  return s->count == 1 ? 0 : s->at[SLOT(plan)];
}
// Wayland borrows the current planner from the presenter. Never reopen
// a native path, especially when the policy runs in a worker.
void *ml_pacing_lookup(void *stack, const char *name) {
  const PacingStack *s = stack;
  if (!s || !name) return NULL;
  uint32_t i = ml_pacing_planner(s);
  return i < s->count && !(s->off & 1u << i) ? (void *)lookup(s, i, name) : NULL;
}
int ml_pacing_supports_proposals(const PacingStack *s) { return streaming_pacing_has_proposal(s->table); }

int ml_pacing_supports_live(const StreamingPacingV1 *api) {
  return streaming_pacing_has_apply_setting(api);
}

// Only a trusted broker can translate a legacy publication. Resolve the
// selected layer's identity here, never from a provider-supplied pointer.
int ml_pacing_publication(const PacingStack *s, uint32_t *mask) {
  if (!mask || !s || !s->broker || s->count != 1 || s->off || !s->layer[0].module) return 0;
  typedef uint32_t (*Publication)(const char *);
  Publication read = (Publication)lookup(s, 0, "streaming_pacing_published_v1");
  if (!read) return 0;
  *mask = read(s->layer[0].id);
  return 1;
}
