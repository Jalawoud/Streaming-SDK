#pragma once
#include "draw_inputs.h"
#include <SDL.h>

// On the thread owning SDL's OpenGL renderer. The stage and its plugins must
// be released before SDL destroys that context. No swap or readback here.
void *streaming_gl_open(SDL_Renderer *renderer);
void *streaming_gl_device(void *stage);
// Optional trusted broker hook. The stage borrows input, output and output
// FBO names for one draw only. No plugin-provided function enters this slot.
typedef int (*StreamingGlSurfaces)(const EffectInput *, unsigned, unsigned, unsigned *);
void streaming_gl_set_surfaces(void *stage, StreamingGlSurfaces surfaces, StreamingPresentLayer layer,
                               StreamingBeginLayer begin);
// GL 3.3, GL 2.1 and ES 3.0. Upload and draw the original IYUV planes before repair and overlays.
int streaming_gl_prepare_effect(void *stage);
int streaming_gl_effect(void *stage, const StreamingEffectPlanV1 *plan,
                        const uint8_t *bytes, size_t length, unsigned w, unsigned h, int full);
int streaming_gl_draw(void *stage, DrawInputs *inputs, const StreamingFrameMeta *frame,
               uint64_t id, uint64_t now_us, uint64_t target_us);
void streaming_gl_reset(void *stage);
void streaming_gl_close(void *stage);
