// A real package with a failing wrapper plus four unchanged SDK examples.
#undef NDEBUG
#include <assert.h>
#include "plugin_draw.h"

#ifdef FAIL_EFFECT
static const StreamingSupportedV1 *ready;
STREAMING_MEDIA_EXPORT int32_t streaming_support_v1(const char *contract, const StreamingSupportedV1 *next, uint32_t count) {
    ready = !strcmp(contract, "video-draw/1") && count == 1 &&
            !strcmp(next->id, "core.video-draw.warm") && next->context ? next : NULL;
    return ready ? 0 : -1;
}
static void *start(const StreamingOpenV1 *info) {
    assert(ready && info->size >= sizeof(StreamingDrawOpenV1));
    return &ready;
}
static void finish(void *context) {
    // Even a disabled wrapper is allowed to read its borrow until close.
    assert(context == &ready && ready && ready->context);
    assert(!strcmp(ready->id, "core.video-draw.warm"));
    ready = NULL;
}
static int32_t redraw(void *context, uint64_t now) { return context == &ready && now > 0; }
static int32_t fail(void *context, const StreamingDrawFrameV1 *frame) {
    assert(context == &ready && frame->id <= 4);
    assert(streaming_find_image(frame, STREAMING_IMAGE_PICTURE, NULL));
    assert(streaming_find_image(frame, STREAMING_IMAGE_SOURCE, "core.video-source.pattern"));
    const StreamingImageV1 *last = streaming_find_image(frame, STREAMING_IMAGE_PREVIOUS, NULL);
    // The generated redraw at 2 cannot replace frame 1. A reset precedes 4.
    if (frame->id == 2 || frame->id == 3) assert(last && last->id == 1);
    else assert(!last);
    return frame->id == 4 ? -1 : 0;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDrawMediaV1 table = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(table), .id = "core.video-draw.fail",
                 .contract = "video-draw/1", .capabilities = STREAMING_DRAW_PREVIOUS,
                 .open = start, .close = finish},
        .effect = fail, .redraw = redraw
    };
    return &table.base;
}
#else
#include <SDL.h>
#include <stdio.h>
#include "../draw_gl_api.h"
#include "../draw_gl.h"

// Exercise the raw table API as a custom compositor would. The wrapper uses
// the address of its borrowed StreamingSupportedV1 pointer as its test context.
static void check_borrow(StreamingPluginManager *manager, SDL_Renderer *renderer, StreamingOpenV1 info) {
    void *stage = streaming_gl_open(renderer);
    assert(stage);
    StreamingDrawOpenV1 args = {.base = info, .device = streaming_gl_device(stage)};
    args.base.size = sizeof(args);
#ifdef STREAMING_GL21
    args.backend = STREAMING_DRAW_GL21;
#else
    args.backend = STREAMING_GL_ES ? STREAMING_DRAW_GLES : STREAMING_DRAW_OPENGL;
#endif
    StreamingPluginSession *s = streaming_plugins_open(manager, "video-draw/1", &args.base);
    assert(s);
    int32_t front = streaming_plugins_claim(s, "picture.effect", 0);
    int32_t next = streaming_plugins_claim(s, "picture.effect", 1);
    assert(front >= 0 && next >= 0 && front != next);
    void *ctx = NULL;
    const StreamingMediaV1 *table = streaming_plugins_get(s, front, &ctx);
    assert(table && ctx && !strcmp(table->id, "core.video-draw.fail"));
    const StreamingSupportedV1 *borrow = *(const StreamingSupportedV1 **)ctx;
    void *before = NULL;
    assert(borrow && streaming_plugins_get(s, next, &before) == borrow->table);
    assert(before && before == borrow->context);
    assert(streaming_plugins_disable(s, front) == 1);
    assert(streaming_plugins_claim(s, "picture.effect", 0) == next);
    assert(!streaming_plugins_get(s, front, &ctx) && !ctx);
    assert(streaming_plugins_get(s, next, &ctx) == borrow->table && ctx == before);
    streaming_plugins_close(s);
    streaming_gl_close(stage);
}

enum { W = 128, H = 64 };
static void pixel(int x, int y, int r, int g, int b) {
    uint8_t rgb[4];
    glReadPixels(x, H - 1 - y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, rgb);
    assert(glGetError() == GL_NO_ERROR);
    assert(abs(rgb[0]-r) <= 1 && abs(rgb[1]-g) <= 1 && abs(rgb[2]-b) <= 1);
}

int main(int argc, char **argv) {
    assert(argc == 6);
    StreamingOpenV1 info = {.size = sizeof(info), .width = W, .height = H, .fps = 60, .format = 1};
    StreamingPluginManager *manager = streaming_plugins_create("draw-test", "1.0.0", argv[1], argv[2]);
    assert(manager);
    StreamingPluginDraw *draw = streaming_draw_open(manager, &info, NULL);
    assert(draw && !streaming_draw_count(draw));
    StreamingEffectPlanV1 plan = {.size = sizeof(plan)};
    assert(!streaming_draw_effect_plan(draw, &plan));
    assert(!streaming_draw_sdl(draw, NULL, 0, 0, 0) && !streaming_draw_redraw(draw, 0));
    streaming_draw_reset(draw);
    streaming_draw_close(draw);
    streaming_plugins_destroy(manager);

    assert(SDL_Init(SDL_INIT_VIDEO) == 0);
#if STREAMING_GL_ES
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 3);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MINOR_VERSION, 0);
#endif
    SDL_Window *window = SDL_CreateWindow("draw", 0, 0, W, H, SDL_WINDOW_OPENGL | SDL_WINDOW_HIDDEN);
    assert(window);
    SDL_Renderer *renderer = SDL_CreateRenderer(window, -1, SDL_RENDERER_ACCELERATED);
    assert(renderer);
    manager = streaming_plugins_create("draw-test", "1.0.0", argv[1], argv[4]);
    assert(manager);
    draw = streaming_draw_open(manager, &info, renderer);
    assert(draw && streaming_draw_count(draw) == 1);
    assert(streaming_draw_effect_plan(draw, &plan) == 1);
    assert(plan.size == sizeof(plan) && plan.scale == STREAMING_SCALE_SHARP_BILINEAR &&
           plan.deband == 8 && plan.dither == 2);
    plan.size = 1;
    assert(streaming_draw_effect_plan(draw, &plan) == -1);
    plan.size = sizeof(plan);
    streaming_draw_close(draw);
    streaming_plugins_destroy(manager);

    manager = streaming_plugins_create("draw-test", "1.0.0", argv[1], argv[5]);
    assert(manager);
    draw = streaming_draw_open(manager, &info, renderer);
    assert(draw && streaming_draw_count(draw) == 2);
    assert(streaming_draw_effect_plan(draw, &plan) == 1);
    assert(plan.scale == STREAMING_SCALE_SHARP_BILINEAR && plan.deband == 8 && plan.dither == 2);
    streaming_draw_close(draw);
    StreamingDrawOpenV1 args = {.base = info};
    args.base.size = sizeof(args);
    StreamingPluginSession *s = streaming_plugins_open(manager, "video-draw/1", &args.base);
    assert(s);
    int32_t front = streaming_plugins_claim(s, "picture.effect", 0);
    int32_t next = streaming_plugins_claim(s, "picture.effect", 1);
    assert(front >= 0 && next >= 0 && front != next);
    assert(streaming_plugins_effect_plan(s, front, &plan) == 1);
    assert(plan.scale == STREAMING_SCALE_SHARP_BILINEAR && plan.deband == 8 && plan.dither == 2);
    assert(streaming_plugins_effect_plan(s, next, &plan) == 0);
    assert(streaming_plugins_disable(s, front) == 1);
    assert(streaming_plugins_effect_plan(s, front, &plan) == 0);
    assert(streaming_plugins_effect_plan(s, next, &plan) == 1);
    assert(plan.scale == STREAMING_SCALE_LINEAR && plan.deband == 8 && plan.dither == 2);
    assert(streaming_plugins_disable(s, next) == 0);
    assert(streaming_plugins_effect_plan(s, next, &plan) == 0);
    streaming_plugins_close(s);
    streaming_plugins_destroy(manager);

    SDL_SetRenderDrawColor(renderer, 255, 255, 255, 255);
    assert(!SDL_RenderClear(renderer));
    manager = streaming_plugins_create("draw-test", "1.0.0", argv[1], argv[3]);
    assert(manager);
    assert(!streaming_draw_open(manager, &info, NULL));
    check_borrow(manager, renderer, info);
    draw = streaming_draw_open(manager, &info, renderer);
    if (!draw) fprintf(stderr, "%s\n", streaming_plugins_error());
    assert(draw && streaming_draw_count(draw) == 4 && streaming_draw_redraw(draw, 1) == 1);
    assert(!streaming_draw_effect_plan(draw, &plan));
    streaming_plugins_destroy(manager); // sessions retain their libraries
    StreamingFrameMeta meta = {0};
    for (int i = 1; i <= 4; ++i) {
        if (i == 4) streaming_draw_reset(draw);
        meta.tags[0] = i == 2 ? 0 : i;
        assert(!SDL_RenderClear(renderer));
        assert(!streaming_draw_sdl(draw, &meta, i, 1000 * i, 0));
    }
    assert(streaming_draw_count(draw) == 3 && !streaming_draw_redraw(draw, 5000));
    pixel(10, 22, 255, 255, 255); // failed wrapper leaves original intact
    pixel(112, 22, 0, 192, 0);   // source and layer still run
    for (int i = 5; i <= 6; ++i) {
        assert(!SDL_RenderClear(renderer));
        meta.tags[0] = i;
        assert(!streaming_draw_sdl(draw, &meta, i, 1000 * i, 0));
        StreamingViewportV1 v = streaming_draw_viewport(draw);
        assert(v.source[0] == .25f && v.destination[1] == .25f && v.destination[2] == .5f);
        pixel(10, 9, 0, 0, 0);       // fitted into the left half
        pixel(10, 25, 255, 255, 128); // Warm took over
        pixel(112, 42, 0, 0, 192);
        streaming_draw_reset(draw);
        assert(streaming_draw_viewport(draw).source[0] == 0);
    }
    streaming_draw_close(draw);
    fprintf(stderr, "Drawing fallback and source composition passed on GL %s\n", glGetString(GL_VERSION));
    SDL_DestroyRenderer(renderer);
    SDL_DestroyWindow(window);
    SDL_Quit();
}
#endif
