#pragma once
// Optional adapter for application-owned renderers. Compile plugin_draw.c
// from modules/client with the app. Link the plugin manager and either
// D3D11 + D3DCompiler on Windows, or SDL2 + OpenGL with draw_gl.c elsewhere.
// Match the GL profile across the adapter, stage and plugins. Defaults are
// GL 2.1 on macOS, ES 3.0 on Android and GL 3.3 on Linux. Define STREAMING_GLES
// or STREAMING_GL21 to select ES or GL 2.1 on Linux.
#include "plugin_manager.h"
#include "draw_provider.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct StreamingPluginDraw StreamingPluginDraw;

// Use one render thread for all calls, including reset and close. Pass the
// negotiated stream format in info and an ID3D11Device* on Windows or an
// SDL_Renderer* elsewhere. Keep its GL context current for all adapter calls.
// The renderer must outlive the adapter. The manager may be destroyed after open.
// Returns NULL on failure. An empty selection succeeds without a GPU.
StreamingPluginDraw *streaming_draw_open(StreamingPluginManager *manager, const StreamingOpenV1 *info, void *renderer);
// Also lend application state to linked video-draw and video-source callbacks.
// The StreamingOwnerOpenV1 prefix carries the same device and backend as StreamingDrawOpenV1.
// Keep owner available through streaming_draw_close, including during failure cleanup.
StreamingPluginDraw *streaming_draw_open_for(StreamingPluginManager *manager, const StreamingOpenV1 *info,
                               void *renderer, void *owner);
void streaming_draw_close(StreamingPluginDraw *draw);

// Call BEFORE rendering the picture. On 1, apply the combined parameters
// while sampling the original planes. See modules/client/effect.glsl.
// A post-render pass cannot recover the original source resolution.
// Set out->size to sizeof(*out). Returns 0 when no plan is active, -1 on
// invalid arguments. The presenter never waits on a plan worker.
int32_t streaming_draw_effect_plan(const StreamingPluginDraw *draw, StreamingEffectPlanV1 *out);

// Run after rendering the picture and before the HUD and final presentation.
// Neither function swaps buffers. Returns 0 on success (including no plugins),
// negative on an invalid call or stage failure. An individual plugin failure
// disables that provider for this session and leaves the others running.
#ifdef _WIN32
// Supply an ID3D11Texture2D* and set frame->context, target, frame, id,
// picture, colour, epoch, times, width and height. Rebind D3D11 pipeline
// state after drawing. The frame and back buffer are borrowed for this call.
int streaming_draw_d3d11(StreamingPluginDraw *draw, void *back_texture, const StreamingDrawFrameV1 *frame);
#else
// Use the same monotonic clock as the presenter. target_us may be zero.
int streaming_draw_sdl(StreamingPluginDraw *draw, const StreamingFrameMeta *meta, uint64_t id,
                uint64_t now_us, uint64_t target_us);
#endif

// Active video-draw providers, excluding image sources.
uint32_t streaming_draw_count(const StreamingPluginDraw *draw);
// Reset timing and picture history after a discontinuity.
void streaming_draw_reset(StreamingPluginDraw *draw);
// When idle, 1 requests a fresh pass on the last picture. Limit to one per
// 16 ms. Use zeroed frame metadata for such a redraw.
int streaming_draw_redraw(StreamingPluginDraw *draw, uint64_t now_us);
// Mapping for pointer input after the most recent successful draw.
StreamingViewportV1 streaming_draw_viewport(const StreamingPluginDraw *draw);

#ifdef __cplusplus
}
#endif
