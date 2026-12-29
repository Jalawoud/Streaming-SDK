// Bridge manager-owned instances to the same compositors used by the player.
// The adapter owns no presentation clock, output surface, or device.
#include "plugin_draw.h"
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#ifndef COBJMACROS
#define COBJMACROS
#endif
#include <d3d11.h>
#include "draw_stage.h"
#else
#include "draw_gl_api.h"
#include "draw_gl.h"
#endif

static const StreamingViewportV1 full = {{0, 0, 1, 1}, {0, 0, 1, 1}};

typedef struct {
    const StreamingDrawMediaV1 *api;
    void *context;
} Drawer;

struct StreamingPluginDraw {
    StreamingPluginSession *draws, *sources;
    Drawer drawer[STREAMING_MAX_DRAWS];
    uint32_t slots, active, images;
    SourceInput source[STREAMING_MAX_SOURCES];
    int32_t effect, view, place;
    StreamingViewportV1 shown;
#ifdef _WIN32
    ID3D11Device *device;
    DrawStage stage;
#else
    void *stage;
#endif
};

void streaming_draw_close(StreamingPluginDraw *draw) {
    if (!draw) return;
    if (draw->draws) streaming_plugins_close(draw->draws);
    if (draw->sources) streaming_plugins_close(draw->sources);
#ifdef _WIN32
    draw_stage_close(&draw->stage);
#else
    if (draw->stage) streaming_gl_close(draw->stage);
#endif
    free(draw);
}

uint32_t streaming_draw_count(const StreamingPluginDraw *draw) {
    return draw ? draw->active : 0;
}

int32_t streaming_draw_effect_plan(const StreamingPluginDraw *draw, StreamingEffectPlanV1 *out) {
    if (!draw || !out || out->size != sizeof(*out)) return -1;
    if (!draw->draws) return 0;
    int32_t index = streaming_plugins_claim(draw->draws, "picture.effect", 0);
    return index < 0 ? 0 : streaming_plugins_effect_plan(draw->draws, (uint32_t)index, out);
}

StreamingViewportV1 streaming_draw_viewport(const StreamingPluginDraw *draw) {
    return draw ? draw->shown : full;
}

void streaming_draw_reset(StreamingPluginDraw *draw) {
    if (!draw) return;
    if (draw->draws) streaming_plugins_reset(draw->draws);
    if (draw->sources) streaming_plugins_reset(draw->sources);
    draw->shown = full;
#ifdef _WIN32
    draw_stage_reset(&draw->stage);
    // A reset may rewind image IDs. Invalidate cached uploads and ask each
    // layer for a fresh picture without recompiling the stage shaders.
    for (uint32_t i = 0; i < STREAMING_MAX_SOURCES; ++i) draw_image_close(&draw->stage.source[i]);
    for (uint32_t i = 0; i < STREAMING_MAX_DRAWS; ++i) draw_image_close(&draw->stage.layer[i].image);
#else
    if (draw->stage) streaming_gl_reset(draw->stage);
#endif
}

// The manager resolves conflicts. A wrapper can leave a callback to the
// provider it supports. Resolve this only at open or after a failure.
static int32_t owner(StreamingPluginDraw *draw, const char *claim, int effect) {
    for (uint32_t pos = 0; pos < draw->slots; ++pos) {
        int32_t index = streaming_plugins_claim(draw->draws, claim, pos);
        if (index < 0 || (uint32_t)index >= draw->slots) break;
        const StreamingDrawMediaV1 *api = draw->drawer[index].api;
        if (api && (effect ? api->effect != NULL : api->viewport != NULL)) return index;
    }
    return -1;
}

static void choose(StreamingPluginDraw *draw) {
    draw->effect = owner(draw, "picture.effect", 1);
    draw->view = owner(draw, "picture.view", 0);
    draw->place = owner(draw, "picture.place", 0);
}

static void disable_draw(StreamingPluginDraw *draw, uint32_t i) {
    if (!draw->drawer[i].api) return;
    streaming_plugins_disable(draw->draws, i);
    draw->drawer[i].api = NULL;
    choose(draw);
    if (--draw->active == 0) {
        draw->shown = full;
        if (draw->sources) streaming_plugins_close(draw->sources);
        draw->sources = NULL;
        draw->images = 0;
    }
}

// Keep source indices stable across failures. D3D11 caches uploads by slot
// and two different cameras can both start at image 1.
static int32_t absent(void *context, uint64_t now, StreamingSourceImageV1 *image) {
    (void)context;
    (void)now;
    (void)image;
    return 0;
}

StreamingPluginDraw *streaming_draw_open(StreamingPluginManager *manager, const StreamingOpenV1 *info, void *renderer) {
    return streaming_draw_open_for(manager, info, renderer, NULL);
}

StreamingPluginDraw *streaming_draw_open_for(StreamingPluginManager *manager, const StreamingOpenV1 *info,
                               void *renderer, void *owner) {
    if (!manager || !info || info->size < sizeof(*info)) return NULL;
    int32_t selected = streaming_plugins_selected(manager, "video-draw/1");
    if (selected < 0 || (selected && !renderer)) return NULL;
    StreamingPluginDraw *draw = calloc(1, sizeof(*draw));
    if (!draw) return NULL;
    draw->shown = full;
    if (!selected) return draw;

    StreamingDrawOpenV1 args = {.base = *info};
    args.base.size = sizeof(args);
    args.base.settings = NULL;
    args.base.window = NULL;
#ifdef _WIN32
    args.backend = STREAMING_DRAW_D3D11;
    args.device = draw->device = renderer;
#else
    SDL_RendererInfo driver;
    if (SDL_GetRendererInfo(renderer, &driver) || !driver.name ||
        strcmp(driver.name, STREAMING_GL_ES ? "opengles2" : "opengl")) goto fail;
    draw->stage = streaming_gl_open(renderer);
    if (!draw->stage) goto fail;
    args.device = streaming_gl_device(draw->stage);
#ifdef STREAMING_GL21
    args.backend = STREAMING_DRAW_GL21;
#else
    args.backend = STREAMING_GL_ES ? STREAMING_DRAW_GLES : STREAMING_DRAW_OPENGL;
#endif
#endif
    draw->draws = streaming_plugins_open_for(manager, "video-draw/1", &args.base, owner);
    if (!draw->draws) goto fail;
    draw->slots = streaming_plugins_count(draw->draws);
    if (draw->slots > STREAMING_MAX_DRAWS) goto fail;
    int needs_images = 0;
    for (uint32_t i = 0; i < draw->slots; ++i) {
        Drawer *p = &draw->drawer[i];
        p->api = (const StreamingDrawMediaV1 *)streaming_plugins_get(draw->draws, i, &p->context);
        if (p->api) {
            ++draw->active;
            if (p->api->effect || p->api->layer) needs_images = 1;
        }
    }
    if (!draw->active) return draw;
    choose(draw);
    // Neither a plan nor a viewport-only provider can consume source pixels.
    if (!needs_images) return draw;
    draw->sources = streaming_plugins_open_for(manager, "video-source/1", &args.base, owner);
    if (!draw->sources) goto fail;
    uint32_t count = streaming_plugins_count(draw->sources);
    for (uint32_t i = 0; i < count; ++i) {
        if (i >= STREAMING_MAX_SOURCES) {
            streaming_plugins_disable(draw->sources, i);
            continue;
        }
        SourceInput *p = &draw->source[i];
        const StreamingSourceMediaV1 *source =
            (const StreamingSourceMediaV1 *)streaming_plugins_get(draw->sources, i, &p->context);
        p->name = source ? source->base.id : "";
        p->read = source ? source->read : absent;
        ++draw->images;
    }
    return draw;

fail:
    streaming_draw_close(draw);
    return NULL;
}

int streaming_draw_redraw(StreamingPluginDraw *draw, uint64_t now_us) {
    if (!draw) return -1;
    int wanted = 0;
    for (uint32_t i = 0; i < draw->slots; ++i) {
        Drawer *p = &draw->drawer[i];
        if (!p->api || !p->api->redraw) continue;
        int32_t result = p->api->redraw(p->context, now_us);
        if (result != 0 && result != 1) disable_draw(draw, i);
        wanted |= result == 1;
    }
    return wanted;
}

static int valid(const float r[4]) {
    return r[0] >= 0 && r[1] >= 0 && r[2] > 0 && r[3] > 0 &&
           r[0] + r[2] <= 1 && r[1] + r[3] <= 1;
}

static int viewport(StreamingPluginDraw *draw, int32_t index, StreamingViewportV1 *result) {
    *result = full;
    if (index < 0) return 1;
    Drawer *p = &draw->drawer[index];
    p->api->viewport(p->context, result);
    if (valid(result->source) && valid(result->destination)) return 1;
    disable_draw(draw, (uint32_t)index);
    return 0;
}

typedef struct {
    DrawInputs in;
    LayerInput layer[STREAMING_MAX_DRAWS];
    uint32_t index[STREAMING_MAX_DRAWS];
} Pass;

static void prepare(StreamingPluginDraw *draw, Pass *pass) {
    DrawInputs *in = &pass->in;
    StreamingViewportV1 view, place;
    // A bad viewport removes one provider and can change both answers.
    while (!viewport(draw, draw->view, &view) || !viewport(draw, draw->place, &place)) {}
    in->view = view;
    memcpy(in->view.destination, place.destination, sizeof(in->view.destination));
    in->moves = memcmp(&in->view, &full, sizeof(full)) != 0;
    in->layer = pass->layer;
    in->source = draw->source;
    in->sources = draw->images;
    for (uint32_t i = 0; i < draw->slots; ++i) {
        Drawer *p = &draw->drawer[i];
        if (!p->api) continue;
        const StreamingMediaV1 *base = &p->api->base;
        if (p->api->effect) {
            // The front effect can call the ones it supports.
            in->effect.flags |= base->capabilities & (STREAMING_DRAW_PICTURE | STREAMING_DRAW_PREVIOUS);
            if (draw->effect == (int32_t)i) {
                in->effect.context = p->context;
                in->effect.id = base->id;
                in->effect.run = p->api->effect;
            }
        }
        if (p->api->layer) {
            pass->index[in->layers] = i;
            in->layer[in->layers++] = (LayerInput){
                .id = base->id, .context = p->context, .run = p->api->layer,
                .flags = base->capabilities & STREAMING_DRAW_PICTURE
            };
        }
    }
}

static int failed(int32_t result) { return result != 0 && result != 1; }

static void finish(StreamingPluginDraw *draw, const Pass *pass) {
    const DrawInputs *in = &pass->in;
    if (!in->ran) return;
    draw->shown = in->shown;
    if (in->effect.run && failed(in->effect.result)) disable_draw(draw, (uint32_t)draw->effect);
    for (uint32_t i = 0; i < in->layers; ++i)
        if (failed(in->layer[i].result)) disable_draw(draw, pass->index[i]);
    for (uint32_t i = 0; i < draw->images; ++i) {
        if (failed(draw->source[i].result)) {
            streaming_plugins_disable(draw->sources, i);
            draw->source[i] = (SourceInput){.name = "", .read = absent};
        }
    }
}

#ifdef _WIN32
int streaming_draw_d3d11(StreamingPluginDraw *draw, void *back_texture, const StreamingDrawFrameV1 *frame) {
    if (!draw) return -1;
    if (!draw->active) return 0;
    if (!frame || frame->size < sizeof(*frame) || !frame->frame || !frame->context ||
        !frame->target || !back_texture || !frame->width || !frame->height ||
        !valid(frame->picture.source) || !valid(frame->picture.destination)) return -1;
    Pass pass = {0};
    prepare(draw, &pass);
    if (!pass.in.layers && !pass.in.effect.run && !pass.in.moves) {
        draw->shown = frame->picture;
        return 0;
    }
    StreamingDrawFrameV1 local = *frame;
    local.size = sizeof(local);
    if (!draw_stage_run(&draw->stage, draw->device, frame->context, back_texture,
                        frame->target, &local, &pass.in)) return -1;
    finish(draw, &pass);
    return 0;
}
#else
int streaming_draw_sdl(StreamingPluginDraw *draw, const StreamingFrameMeta *meta, uint64_t id,
                uint64_t now_us, uint64_t target_us) {
    if (!draw) return -1;
    if (!draw->active) return 0;
    if (!meta) return -1;
    Pass pass = {0};
    prepare(draw, &pass);
    pass.in.shown = full;
    if (!streaming_gl_draw(draw->stage, &pass.in, meta, id, now_us, target_us)) return -1;
    finish(draw, &pass);
    return 0;
}
#endif
