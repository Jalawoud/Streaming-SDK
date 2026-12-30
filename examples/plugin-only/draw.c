// A small existing SDL renderer. Only open, draw and close touch the adapter.
#include "plugin_draw.h"
#include <SDL.h>
#include <stdio.h>
#if defined(STREAMING_GLES)
#include <GLES3/gl3.h>
#elif defined(__APPLE__)
#define GL_SILENCE_DEPRECATION
#include <OpenGL/gl.h>
#else
#include <GL/gl.h>
#endif

enum { INPUT_W = 1280, INPUT_H = 720, WIDTH = 160, HEIGHT = 90 };

int draw(StreamingPluginManager *manager, const StreamingOpenV1 *video, void *view) {
    static uint8_t rgba[WIDTH * HEIGHT * 4];
#ifdef DRAW_RGBA_INPUT
    static uint8_t input[sizeof(rgba)];
#else
    static uint8_t input[INPUT_W * INPUT_H * 3 / 2];
#endif
    if (video->width != INPUT_W || video->height != INPUT_H) return 1;
    if (SDL_Init(SDL_INIT_VIDEO)) { fprintf(stderr, "%s\n", SDL_GetError()); return 1; }
#if defined(STREAMING_GLES)
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 3);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_MINOR_VERSION, 0);
#endif
    // Compare the same RGBA8 format as the effect's intermediate texture.
    SDL_GL_SetAttribute(SDL_GL_RED_SIZE, 8);
    SDL_GL_SetAttribute(SDL_GL_GREEN_SIZE, 8);
    SDL_GL_SetAttribute(SDL_GL_BLUE_SIZE, 8);
    SDL_GL_SetAttribute(SDL_GL_ALPHA_SIZE, 8);
    SDL_Window *window = SDL_CreateWindow("Plugin check", 0, 0, WIDTH, HEIGHT,
                                          SDL_WINDOW_OPENGL | SDL_WINDOW_HIDDEN);
    SDL_Renderer *renderer = window ? SDL_CreateRenderer(window, -1, SDL_RENDERER_ACCELERATED) : NULL;
#ifdef DRAW_RGBA_INPUT
    SDL_Texture *texture = renderer ? SDL_CreateTexture(renderer, SDL_PIXELFORMAT_RGBA32,
                                                        SDL_TEXTUREACCESS_STREAMING, WIDTH, HEIGHT) : NULL;
#else
    SDL_Texture *texture = renderer ? SDL_CreateTexture(renderer, SDL_PIXELFORMAT_IYUV,
                                                        SDL_TEXTUREACCESS_STREAMING,
                                                        INPUT_W, INPUT_H) : NULL;
#endif
    int width = 0, height = 0, status = 1;
    uint32_t sequence = 0;
    StreamingPluginDraw *stage = NULL;
    if (!texture || SDL_GetRendererOutputSize(renderer, &width, &height) ||
        width != WIDTH || height != HEIGHT) goto done;
    // A second quantization pass must not dither unchanged channels.
    glDisable(GL_DITHER);
    stage = streaming_draw_open_for(manager, video, renderer, view);
    if (!stage) goto done;

    for (;;) {
        size_t n = fread(input, 1, sizeof(input), stdin);
        if (!n && feof(stdin) && !ferror(stdin)) break;
        if (n != sizeof(input)) goto done;
        SDL_PumpEvents();
#ifdef DRAW_RGBA_INPUT
        if (SDL_UpdateTexture(texture, NULL, input, WIDTH * 4)) goto done;
#else
        const uint8_t *u = input + INPUT_W * INPUT_H;
        const uint8_t *v = u + INPUT_W * INPUT_H / 4;
        if (SDL_UpdateYUVTexture(texture, NULL, input, INPUT_W, u, INPUT_W / 2, v, INPUT_W / 2)) goto done;
#endif
        if (SDL_RenderClear(renderer) || SDL_RenderCopy(renderer, texture, NULL, NULL)) goto done;

        StreamingFrameMeta meta = {.tags = {++sequence}};
        if (streaming_draw_sdl(stage, &meta, sequence, SDL_GetTicks64() * 1000, 0) < 0) goto done;

        // Both the linked and packaged zoom must select the exact centre half.
        if (streaming_draw_count(stage) == 2) {
            StreamingViewportV1 viewport = streaming_draw_viewport(stage);
            if (viewport.source[0] != .25f || viewport.source[1] != .25f ||
                viewport.source[2] != .5f || viewport.source[3] != .5f ||
                viewport.destination[0] != 0 || viewport.destination[1] != 0 ||
                viewport.destination[2] != 1 || viewport.destination[3] != 1) goto done;
        }
        // Readback is only for the pixel check. The app still owns every swap.
        if (SDL_RenderFlush(renderer)) goto done;
        glReadPixels(0, 0, WIDTH, HEIGHT, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
        if (glGetError() != GL_NO_ERROR ||
            fwrite(rgba, 1, sizeof(rgba), stdout) != sizeof(rgba)) goto done;
        SDL_RenderPresent(renderer);
    }
    status = 0;
done:
    if (status) fprintf(stderr, "SDL drawing failed at frame %u: %s\n", sequence, SDL_GetError());
    if (stage) streaming_draw_close(stage);
    if (texture) SDL_DestroyTexture(texture);
    if (renderer) SDL_DestroyRenderer(renderer);
    if (window) SDL_DestroyWindow(window);
    SDL_Quit();
    return status;
}
