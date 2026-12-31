#pragma once
#include "draw_provider.h"

enum { STREAMING_MAX_DRAWS = 16, STREAMING_MAX_SOURCES = 8, STREAMING_MAX_SOURCE_EDGE = 8192 };

// Private Rust bridge. Everything after flags or raise is an output. gpu_us is
// zero unless a measurement came in.
typedef struct {
  void *context;
  const char *id;
  StreamingEffectFn run; // NULL if nobody claimed it
  uint32_t flags;
  int32_t result;
  uint64_t cpu_us, gpu_us;
} EffectInput;
typedef struct {
  void *context;
  const char *id;
  StreamingLayerFn run;
  uint32_t flags, raise; // the user clicked it
  int32_t result;
  uint32_t shown, order; // STREAMING_LAYER_*, and the position from the bottom
  float area[4];
  uint64_t cpu_us, gpu_us;
} LayerInput;

// A host-only loan for the final composite. The proxy owns the native
// view and the completion routine. Neither crosses the worker protocol.
typedef struct {
  void *view, *owner;
  int (*finish)(void *);
} StreamingLayerSample;
typedef void (*StreamingBeginLayer)(const EffectInput *, const LayerInput *,
                                    const StreamingDrawFrameV1 *, const StreamingLayerV1 *);
typedef int32_t (*StreamingPresentLayer)(const LayerInput *, const StreamingDrawFrameV1 *,
                                         StreamingLayerV1 *, StreamingLayerSample *);
static inline int streaming_sample_done(StreamingLayerSample *sample) {
  int ok = !sample->finish || sample->finish(sample->owner);
  sample->view = sample->owner = NULL;
  sample->finish = NULL;
  return ok;
}
typedef struct {
  void *context;
  StreamingSourceFn read;
  const char *name;
  int32_t result;
} SourceInput;
typedef struct {
  EffectInput effect;
  StreamingViewportV1 view, shown; // wanted, and where the picture really went
  LayerInput *layer;
  SourceInput *source;
  uint32_t moves, layers, sources; // moves: view is not the whole picture in the whole window
  uint32_t ran; // if not, no output means anything
  StreamingEffectPlanV1 plan; // size 0 for no plan, exclusive with effect.run
} DrawInputs;
#ifdef __cplusplus
static_assert(
#else
_Static_assert(
#endif
    sizeof(void *) != 8 || (sizeof(EffectInput) == 48 && sizeof(LayerInput) == 80 &&
               sizeof(SourceInput) == 32 && sizeof(DrawInputs) == 160), "video/drawing.rs has the same structs");
