#pragma once
#define GL_GLEXT_PROTOTYPES
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GL/gl.h>
#include <GL/glext.h>
#include "draw_gl_read.h"
#include <algorithm>
#include <cstdlib>
#include <string>
#include <thread>

namespace external::drawing {

// One worker thread owns every instance in the package. EGL displays are
// shared even between different contexts on that thread. Terminate once,
// after closing the last context, not when removing a single overlay.
class Canvas {
  inline static unsigned users = 0;
  bool es = false;
  EGLDisplay display = EGL_NO_DISPLAY;
  EGLContext context = EGL_NO_CONTEXT;

  struct Texture {
    GLuint id = 0;
    uint32_t width = 0, height = 0, format = 0;

    bool bind(uint32_t w, uint32_t h, uint32_t type) {
      if (!id) glGenTextures(1, &id);
      glActiveTexture(GL_TEXTURE0);
      glBindTexture(GL_TEXTURE_2D, id);
      if (width != w || height != h || format != type) {
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
        glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
        glTexImage2D(GL_TEXTURE_2D, 0, type ? GL_RGB10_A2 : GL_RGBA8, w, h, 0, GL_RGBA,
                     type ? GL_UNSIGNED_INT_2_10_10_10_REV : GL_UNSIGNED_BYTE, nullptr);
        format = type;
        width = w;
        height = h;
      }
      return id && glGetError() == GL_NO_ERROR;
    }
  };

  struct Target {
    GLuint fbo = 0;
    Texture texture;
  };
  Texture inputs[MaxImages];
  Target overlay, effect;

 public:
  bool uses_es() const { return es; }

  bool current() {
    return context != EGL_NO_CONTEXT &&
           (eglGetCurrentContext() == context || eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context));
  }

  bool open(StreamingDrawOpenV1 &info, bool fullPicture) {
    // This process gets no display server, GPU node or host shader cache.
    setenv("LIBGL_ALWAYS_SOFTWARE", "1", 1);
    setenv("GALLIUM_DRIVER", "llvmpipe", 1);
    // Effects may shade every pixel several times. Leave resources for the
    // decoder and presenter and keep the smaller pool for overlay workers.
    const auto threads = fullPicture ? std::clamp(std::thread::hardware_concurrency() / 2, 2u, 8u) : 2u;
    setenv("LP_NUM_THREADS", std::to_string(threads).c_str(), 1);
    setenv("MESA_SHADER_CACHE_DISABLE", "true", 1);
    const EGLDisplay d = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, nullptr);
    if (d == EGL_NO_DISPLAY || !eglInitialize(d, nullptr, nullptr)) return false;
    display = d;
    ++users;
    es = info.backend == STREAMING_DRAW_GLES;
    const bool legacy = info.backend == STREAMING_DRAW_GL21;
    const EGLint format[] = {EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE,
                             es ? EGL_OPENGL_ES3_BIT : EGL_OPENGL_BIT, EGL_NONE};
    EGLConfig cfg;
    EGLint count;
    if (!eglBindAPI(es ? EGL_OPENGL_ES_API : EGL_OPENGL_API) ||
        !eglChooseConfig(d, format, &cfg, 1, &count) || !count) return false;
    // Compatibility provides GLSL 1.20 and immediate mode. The worker
    // itself needs sampler objects and level queries, including for chains.
    const EGLint desktop[] = {EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 3,
                             EGL_CONTEXT_OPENGL_PROFILE_MASK, legacy ? EGL_CONTEXT_OPENGL_COMPATIBILITY_PROFILE_BIT
                                                                    : EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT, EGL_NONE};
    const EGLint mobile[] = {EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 1, EGL_NONE};
    context = eglCreateContext(d, cfg, EGL_NO_CONTEXT, es ? mobile : desktop);
    if (!current()) return false;
    info.device = context;
    if (!legacy && !es) info.backend = STREAMING_DRAW_OPENGL;
    return true;
  }

  ~Canvas() {
    if (display == EGL_NO_DISPLAY) return;
    if (context != EGL_NO_CONTEXT) {
      if (eglGetCurrentContext() == context)
        eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
      // The context does not share resources. Destroying it releases all GL objects.
      eglDestroyContext(display, context);
    }
    if (!--users) eglTerminate(display);
  }

  bool image(size_t i, StreamingImageV1 &view, const uint8_t *rgba, size_t bytes, uint32_t format) {
    if (format > 1 || bytes != pixels(view.width, view.height)) return false;
    glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
    glPixelStorei(GL_UNPACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_UNPACK_SKIP_ROWS, 0);
    if (!inputs[i].bind(view.width, view.height, format)) return false;
    glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, view.width, view.height, GL_RGBA,
                    format ? GL_UNSIGNED_INT_2_10_10_10_REV : GL_UNSIGNED_BYTE, rgba);
    view.view = view.texture = reinterpret_cast<void *>(uintptr_t(inputs[i].id));
    return glGetError() == GL_NO_ERROR;
  }

  bool begin(StreamingDrawFrameV1 &frame, bool layer, uint32_t format) {
    if (format > 1) return false;
    auto &target = layer ? overlay : effect;
    bool clear = !layer || frame.fresh || target.texture.width != frame.width || target.texture.height != frame.height;
    glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
    if (!target.texture.bind(frame.width, frame.height, format)) return false;
    if (!target.fbo) glGenFramebuffers(1, &target.fbo);
    glBindFramebuffer(GL_FRAMEBUFFER, target.fbo);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, target.texture.id, 0);
    if (!target.fbo || glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) return false;
    // Match the presenter's GL contract between callbacks. Layers retain
    // their private pixels while an overlay is visible, including on redraw.
    for (GLenum cap : {GL_BLEND, GL_SCISSOR_TEST, GL_DEPTH_TEST, GL_STENCIL_TEST, GL_CULL_FACE,
                       GL_RASTERIZER_DISCARD}) glDisable(cap);
    if (!es) {
      glDisable(GL_FRAMEBUFFER_SRGB);
      glDisable(GL_COLOR_LOGIC_OP);
    }
    for (int i = 2; i >= 0; --i) {
      glActiveTexture(GL_TEXTURE0 + i);
      glBindTexture(GL_TEXTURE_2D, 0);
      glBindSampler(i, 0);
    }
    glUseProgram(0);
    glBindVertexArray(0);
    glBindBuffer(GL_ARRAY_BUFFER, 0);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
    glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
    glClearColor(0, 0, 0, 0);
    glBlendEquation(GL_FUNC_ADD);
    glBlendFunc(GL_ONE, GL_ZERO);
    glViewport(0, 0, frame.width, frame.height);
    glScissor(0, 0, frame.width, frame.height);
    if (clear) glClear(GL_COLOR_BUFFER_BIT);
    frame.context = context;
    frame.target = reinterpret_cast<void *>(uintptr_t(target.fbo));
    return glGetError() == GL_NO_ERROR;
  }

  bool read(const StreamingDrawFrameV1 &frame, bool layer, uint8_t *rgba, size_t bytes) {
    if (bytes != pixels(frame.width, frame.height)) return false;
    glBindFramebuffer(GL_READ_FRAMEBUFFER, layer ? overlay.fbo : effect.fbo);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    glPixelStorei(GL_PACK_ALIGNMENT, 4);
    glPixelStorei(GL_PACK_ROW_LENGTH, 0);
    glPixelStorei(GL_PACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_PACK_SKIP_ROWS, 0);
    const bool ten = (layer ? overlay : effect).texture.format != 0;
    glReadPixels(0, 0, frame.width, frame.height, GL_RGBA,
                 ten ? GL_UNSIGNED_INT_2_10_10_10_REV : GL_UNSIGNED_BYTE, rgba);
    return glGetError() == GL_NO_ERROR;
  }
};

} // namespace external::drawing
