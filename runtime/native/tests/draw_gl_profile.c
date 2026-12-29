// Test shim around the actual GL21/GLES build of the SDL compositor.
// This code runs on the SDL thread. Only draw provider callbacks run remotely.
#include "draw_gl.h"

// Probe the broker before the real draw. Each oversized source must fail
// without dispatch, and an unrelated target must never receive pixels.
static int32_t checked(void *ctx, const StreamingDrawFrameV1 *frame) {
    const EffectInput *effect = ctx;
    if (frame->image_count != 1 || !frame->images) return -1;
    StreamingDrawFrameV1 invalid = *frame;
    StreamingImageV1 image = *streaming_image(frame, 0);
    invalid.images = &image;
    ++image.width;
    if (effect->run(effect->context, &invalid) >= 0) return -1;
    --image.width;
    ++image.height;
    if (effect->run(effect->context, &invalid) >= 0) return -1;
    --image.height;
    invalid.target = NULL;
    if (effect->run(effect->context, &invalid) >= 0) return -1;
    return effect->run(effect->context, frame);
}

int run_profile(SDL_Renderer *renderer, DrawInputs *inputs, int sandbox) {
    void *stage = streaming_gl_open(renderer);
    if (!stage) return -1;
    if (inputs->plan.size) {
        enum { W = 32, H = 32 };
        unsigned char iyuv[W * H * 3 / 2];
        memset(iyuv, 128, sizeof(iyuv));
        for (int n = 0; n < W * H; ++n) {
            int x = n % W;
            iyuv[n] = x < 16 ? 32 + 4 * (x / 4) : 192;
        }
        int ok = streaming_gl_prepare_effect(stage) &&
            !streaming_gl_effect(stage, &inputs->plan, iyuv, sizeof(iyuv) - 1, W, H, 1) &&
            streaming_gl_effect(stage, &inputs->plan, iyuv, sizeof(iyuv), W, H, 1);
        streaming_gl_close(stage);
        return ok;
    }
    EffectInput effect = inputs->effect;
    if (sandbox) {
        inputs->effect.context = &effect;
        inputs->effect.run = checked;
    }
    StreamingFrameMeta meta = {0};
    int result = streaming_gl_draw(stage, inputs, &meta, 1, 1, 0);
    inputs->effect.context = effect.context;
    inputs->effect.run = effect.run;
    streaming_gl_close(stage);
    return result;
}

#include "draw_gl_api.h"

int run_source(void *ctx, StreamingSourceFn read, int sandbox) {
    StreamingSourceImageV1 v = {.size = sizeof(v)};
    int code = read(ctx, 8, &v);
    if (code != 1) return code;
    if (v.width != 2 || v.height != 2 || v.id != 101) return -1;
    const uint32_t green[] = {0xff00c000, 0xff00c000};
    const uint32_t blue[] = {0xffc00000, 0xffc00000};
    if (sandbox) {
        if (v.view || !v.pixels || v.stride != 8 || v.format != STREAMING_SOURCE_RGBA8) return -1;
        return !memcmp(v.pixels, green, 8) && !memcmp(v.pixels + 8, blue, 8) ? 1 : -1;
    }
    if (!v.view || v.pixels) return -1;
    GLuint fbo = 0;
    GLint saved = 0;
    glGetIntegerv(STREAMING_READ_BINDING, &saved);
    glGenFramebuffers(1, &fbo);
    glBindFramebuffer(STREAMING_READ_FBO, fbo);
    glFramebufferTexture2D(STREAMING_READ_FBO, STREAMING_COLOR, GL_TEXTURE_2D,
                           (GLuint)(uintptr_t)v.view, 0);
    uint32_t image[4] = {0};
    GLint line, x, y, aligned, pbo;
    glGetIntegerv(GL_PACK_ROW_LENGTH, &line);
    glGetIntegerv(GL_PACK_SKIP_PIXELS, &x);
    glGetIntegerv(GL_PACK_SKIP_ROWS, &y);
    glGetIntegerv(GL_PACK_ALIGNMENT, &aligned);
    glGetIntegerv(GL_PIXEL_PACK_BUFFER_BINDING, &pbo);
    glPixelStorei(GL_PACK_ROW_LENGTH, 0);
    glPixelStorei(GL_PACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_PACK_SKIP_ROWS, 0);
    glPixelStorei(GL_PACK_ALIGNMENT, 4);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    glReadPixels(0, 0, 2, 2, GL_RGBA, GL_UNSIGNED_BYTE, image);
    glPixelStorei(GL_PACK_ROW_LENGTH, line);
    glPixelStorei(GL_PACK_SKIP_PIXELS, x);
    glPixelStorei(GL_PACK_SKIP_ROWS, y);
    glPixelStorei(GL_PACK_ALIGNMENT, aligned);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, pbo);
    glBindFramebuffer(STREAMING_READ_FBO, saved);
    glDeleteFramebuffers(1, &fbo);
    return glGetError() == GL_NO_ERROR && !memcmp(image, blue, 8) && !memcmp(image + 2, green, 8) ? 1 : -1;
}
