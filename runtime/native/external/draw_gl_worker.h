#pragma once
#define GL_GLEXT_PROTOTYPES
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GL/gl.h>
#include <GL/glext.h>
#include "draw_gl_read.h"
#include "draw_shared_gl.h"
#include "platform.h"
#include <sys/socket.h>
#include <algorithm>
#include <cstdio>
#include <cstring>
#include <cstdlib>
#include <string>
#include <thread>
#include <dlfcn.h>
#include <fcntl.h>
#include <unistd.h>

namespace external::drawing {

// One worker thread owns every instance in the package. EGL displays are
// shared even between different contexts on that thread. Terminate once,
// after closing the last context, not when removing a single overlay.
class Canvas {
  SharedGL pair, layer_pair;
  bool layer_fresh = true;
  bool hardware_active = false;
  inline static unsigned users = 0;
  bool es = false;
  EGLDisplay display = EGL_NO_DISPLAY;
  EGLContext context = EGL_NO_CONTEXT;
  bool shared_display = false;
  int render_fd = -1;
  void *gbm = nullptr;
  void *device = nullptr;
  void (*destroy)(void *) = nullptr;

  EGLDisplay hardware(const char *node) {
    render_fd = ::open(node, O_RDWR | O_CLOEXEC);
    if (render_fd < 0) return EGL_NO_DISPLAY;
    gbm = dlopen("libgbm.so.1", RTLD_NOW | RTLD_LOCAL);
    if (!gbm) return EGL_NO_DISPLAY;
    auto create = reinterpret_cast<void *(*)(int)>(dlsym(gbm, "gbm_create_device"));
    destroy = reinterpret_cast<void (*)(void *)>(dlsym(gbm, "gbm_device_destroy"));
    if (!create || !destroy || !(device = create(render_fd))) return EGL_NO_DISPLAY;
    return eglGetPlatformDisplay(EGL_PLATFORM_GBM_KHR, device, nullptr);
  }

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
  LayerContents contents;
  bool uses_es() const { return es; }

  bool current() {
    return context != EGL_NO_CONTEXT &&
           (eglGetCurrentContext() == context || eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, context));
  }

  bool open(StreamingDrawOpenV1 &info, bool fullPicture) {
    // A hardware context is local to this worker. Open only the render
    // node staged by the client. Never connect to a display server.
    const char *node = getenv("STREAMING_RENDER_NODE");
    // Effects may shade every pixel several times. Leave resources for the
    // decoder and presenter and keep the smaller pool for overlay workers.
    const auto cores = std::thread::hardware_concurrency();
    const auto threads = fullPicture ? std::clamp(cores / 2, 2u, 8u) : std::clamp(cores / 4, 2u, 4u);
    setenv("LP_NUM_THREADS", std::to_string(threads).c_str(), 1);
    setenv("MESA_SHADER_CACHE_DISABLE", "true", 1);
    if (node) {
      if (initialize(info, hardware(node), true)) return true;
      if (context != EGL_NO_CONTEXT) eglDestroyContext(display, context);
      if (display != EGL_NO_DISPLAY) eglTerminate(display);
      context = EGL_NO_CONTEXT;
      display = EGL_NO_DISPLAY;
      std::fprintf(stderr, "Draw GPU context unavailable, trying software EGL\n");
    }
    setenv("LIBGL_ALWAYS_SOFTWARE", "1", 1);
    setenv("GALLIUM_DRIVER", "llvmpipe", 1);
    return initialize(info, eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, nullptr), false);
  }

  bool initialize(StreamingDrawOpenV1 &info, EGLDisplay d, bool accelerated) {
    if (d == EGL_NO_DISPLAY || !eglInitialize(d, nullptr, nullptr)) return false;
    if ((shared_display = !accelerated)) ++users;
    display = d;
    es = info.backend == STREAMING_DRAW_GLES;
    const bool legacy = info.backend == STREAMING_DRAW_GL21;
    const EGLint format[] = {EGL_SURFACE_TYPE, accelerated ? EGL_WINDOW_BIT : EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE,
                             es ? EGL_OPENGL_ES3_BIT : EGL_OPENGL_BIT, EGL_NONE};
    EGLConfig cfg;
    EGLint count;
    if (!eglBindAPI(es ? EGL_OPENGL_ES_API : EGL_OPENGL_API) ||
        !eglChooseConfig(d, format, &cfg, 1, &count) || !count) return false;
    // Compatibility provides GLSL 1.20 and immediate mode. The worker
    // itself needs sampler objects and level queries, including for chains.
    EGLint desktop[] = {EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 3,
                             EGL_CONTEXT_OPENGL_PROFILE_MASK, legacy ? EGL_CONTEXT_OPENGL_COMPATIBILITY_PROFILE_BIT
                                                                    : EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT, EGL_NONE};
    const EGLint mobile[] = {EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 1, EGL_NONE};
    // Some drivers return precisely the requested version. Allow modern
    // shaders on them while preserving the original 3.3 minimum.
    if (es || legacy) {
      context = eglCreateContext(d, cfg, EGL_NO_CONTEXT, es ? mobile : desktop);
    } else {
      for (int version : {46, 45, 44, 43, 42, 41, 40, 33}) {
        desktop[1] = version / 10;
        desktop[3] = version % 10;
        context = eglCreateContext(d, cfg, EGL_NO_CONTEXT, desktop);
        if (context != EGL_NO_CONTEXT) break;
      }
    }
    if (!current()) return false;
    info.base.flags &= ~STREAMING_DRAW_ACCELERATED;
    const char *renderer = reinterpret_cast<const char *>(glGetString(GL_RENDERER));
    if (accelerated && renderer && !strstr(renderer, "llvmpipe") && !strstr(renderer, "softpipe"))
      info.base.flags |= STREAMING_DRAW_ACCELERATED;
    hardware_active = (info.base.flags & STREAMING_DRAW_ACCELERATED) != 0;
    info.device = context;
    if (!legacy && !es) info.backend = STREAMING_DRAW_OPENGL;
    return true;
  }

  ~Canvas() {
    if (display != EGL_NO_DISPLAY && context != EGL_NO_CONTEXT) {
      if (eglGetCurrentContext() == context)
        eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT);
      // The context does not share resources. Destroying it releases all GL objects.
      eglDestroyContext(display, context);
    }
    if (display != EGL_NO_DISPLAY && (!shared_display || !--users)) eglTerminate(display);
    if (device) destroy(device);
    if (gbm) dlclose(gbm);
    if (render_fd >= 0) ::close(render_fd);
  }

  bool share(const Share &spec) {
    alignas(cmsghdr) unsigned char control[CMSG_SPACE(2 * sizeof(int))]{};
    char tag = 0;
    iovec io{&tag, 1};
    msghdr msg{};
    msg.msg_iov = &io;
    msg.msg_iovlen = 1;
    msg.msg_control = control;
    msg.msg_controllen = sizeof(control);
    ssize_t received;
    do { received = recvmsg(wire::input, &msg, MSG_CMSG_CLOEXEC); } while (received < 0 && errno == EINTR);
    const bool layer = spec.op == ShareLayer;
    const size_t bytes = (layer ? 1 : 2) * sizeof(int);
    auto c = CMSG_FIRSTHDR(&msg);
    if (received != 1 || !c || c->cmsg_level != SOL_SOCKET || c->cmsg_type != SCM_RIGHTS ||
        c->cmsg_len != CMSG_LEN(bytes)) return false;
    int fds[2] = {-1, -1};
    memcpy(fds + int(layer), CMSG_DATA(c), bytes);
    DrawFd input, output;
    input.fd = fds[0];
    output.fd = fds[1];
    auto &surfaces = layer ? layer_pair : pair;
    surfaces.reset();
    if (layer) layer_fresh = true;
    uint8_t uuid[16]{};
    if (tag != 'G' || (msg.msg_flags & MSG_CTRUNC) || !hardware_active || es ||
        !spec.allocation || spec.allocation > (128u << 20) || spec.format > (layer ? 0u : 1u) ||
        !surfaces.load(eglGetProcAddress, uuid) || memcmp(spec.device, uuid, sizeof(uuid))) return false;
    surfaces.spec = spec;
    if ((layer || surfaces.attach(surfaces.input, input)) && surfaces.attach(surfaces.output, output)) return true;
    surfaces.reset();
    return false;
  }

  bool acquire(const Frame &req, StreamingImageV1 &view) {
    if (req.generation != pair.spec.generation || req.width != pair.spec.width ||
        req.height != pair.spec.height || req.format != pair.spec.format) return false;
    view.texture = view.view = reinterpret_cast<void *>(uintptr_t(pair.input));
    return true;
  }

  bool acquire_layer(const Frame &req) const {
    const auto &s = layer_pair.spec;
    return layer_pair.output && req.generation == s.generation && req.width == s.width &&
           req.height == s.height && req.format == s.format;
  }

  bool complete(bool layer, int32_t changed) {
    if (layer && !changed) return true;
    glFinish();
    return glGetError() == GL_NO_ERROR;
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

  bool begin(StreamingDrawFrameV1 &frame, bool layer, uint32_t format, bool shared = false) {
    if (format > 1) return false;
    auto &target = layer ? overlay : effect;
    const bool resize = shared ? layer_fresh :
        target.texture.width != frame.width || target.texture.height != frame.height ||
        target.texture.format != format;
    const bool clear = !layer || contents.clear(shared, resize, frame.fresh);
    if (shared && layer) layer_fresh = false;
    glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
    if (!shared && !target.texture.bind(frame.width, frame.height, format)) return false;
    if (!target.fbo) glGenFramebuffers(1, &target.fbo);
    glBindFramebuffer(GL_FRAMEBUFFER, target.fbo);
    const GLuint name = shared ? (layer ? layer_pair.output : pair.output) : target.texture.id;
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, name, 0);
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

  bool read(const StreamingDrawFrameV1 &frame, bool layer, uint8_t *rgba, size_t bytes, Region r) {
    if (!r.inside(frame.width, frame.height) || bytes != r.bytes()) return false;
    glBindFramebuffer(GL_READ_FRAMEBUFFER, layer ? overlay.fbo : effect.fbo);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    glPixelStorei(GL_PACK_ALIGNMENT, 4);
    glPixelStorei(GL_PACK_ROW_LENGTH, 0);
    glPixelStorei(GL_PACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_PACK_SKIP_ROWS, 0);
    const bool ten = (layer ? overlay : effect).texture.format != 0;
    glReadPixels(r.x, frame.height - r.y - r.h, r.w, r.h, GL_RGBA,
                 ten ? GL_UNSIGNED_INT_2_10_10_10_REV : GL_UNSIGNED_BYTE, rgba);
    return glGetError() == GL_NO_ERROR;
  }
};

} // namespace external::drawing
