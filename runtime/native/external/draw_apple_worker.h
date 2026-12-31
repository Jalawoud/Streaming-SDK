#pragma once
#include <OpenGL/OpenGL.h>
#include <OpenGL/gl3.h>
#include "draw_gl_read.h"
#include <OpenGL/CGLRenderers.h>
#include <cstdlib>
#include "apple_port.h"
#include <OpenGL/CGLIOSurface.h>

namespace external::drawing {
// The worker never receives the window, a host context, or a graphics name.
// It owns a distinct CGL share group. Only dedicated output or checked pixel rectangles leave it.
class Canvas {
  CGLContextObj context = nullptr;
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
  bool uses_es() const { return false; }

  bool current() { return context && CGLSetCurrentContext(context) == kCGLNoError; }
  IOSurfaceRef staged = nullptr, result = nullptr;
  Share inputSpec{};
  uint32_t inputWidth = 0, inputHeight = 0;
  bool tenBit = false;
  ~Canvas() {
    if (staged) CFRelease(staged);
    if (result) CFRelease(result);
    if (context && CGLGetCurrentContext() == context) CGLSetCurrentContext(nullptr);
    if (context) CGLReleaseContext(context);
  }
  bool open(StreamingDrawOpenV1 &info, bool) {
    inputWidth = info.base.width;
    inputHeight = info.base.height;
    tenBit = (info.base.format & STREAMING_FORMAT_TEN_BIT) != 0;
    const char *grant = std::getenv("STREAMING_PRIVATE_CGL");
    const bool hardware = grant && !strcmp(grant, "hardware");
    const auto profile = CGLPixelFormatAttribute(kCGLOGLPVersion_GL4_Core);
    const CGLPixelFormatAttribute attrs[] = {
      kCGLPFAOpenGLProfile, profile, kCGLPFAAllowOfflineRenderers,
      hardware ? kCGLPFAAccelerated : kCGLPFARendererID,
      CGLPixelFormatAttribute(hardware ? 0 : kCGLRendererGenericFloatID),
      CGLPixelFormatAttribute(0)};
    CGLPixelFormatObj pf = nullptr;
    GLint count = 0, accelerated = 0;
    if (CGLChoosePixelFormat(attrs, &pf, &count) || !pf) return false;
    const bool ok = count && !CGLDescribePixelFormat(pf, 0, kCGLPFAAccelerated, &accelerated)
        && bool(accelerated) == hardware && !CGLCreateContext(pf, nullptr, &context);
    CGLReleasePixelFormat(pf);
    if (!ok || !current()) return false;
    info.device = context;
    info.backend = STREAMING_DRAW_OPENGL;
    info.base.flags &= ~STREAMING_DRAW_ACCELERATED;
    if (hardware) info.base.flags |= STREAMING_DRAW_ACCELERATED;
    return true;
  }
  GLuint surfaceTexture = 0;
  Share agreed{};
  bool input(const Share &spec) {
    if (spec.width != inputWidth || spec.height != inputHeight || spec.format != uint32_t(tenBit) ||
        !spec.generation || spec.generation <= inputSpec.generation)
      return false;
    IOSurfaceRef s = apple_port::receive(spec.generation);
    if (!s) return false;
    auto fmt = IOSurfaceGetPixelFormat(s);
    bool valid = IOSurfaceGetWidth(s) == spec.width && IOSurfaceGetHeight(s) == spec.height &&
                 IOSurfaceGetPlaneCount(s) == 2 &&
                 (tenBit ? (fmt == 'x420' || fmt == 'xf20') : (fmt == '420v' || fmt == '420f')) &&
                 IOSurfaceGetAllocSize(s) == spec.allocation && spec.allocation <= (128u << 20);
    for (unsigned i = 0; i < 2 && valid; i++) {
      const size_t bpp = (tenBit ? 2 : 1) << i;
      valid = IOSurfaceGetWidthOfPlane(s, i) == (spec.width >> i) &&
              IOSurfaceGetHeightOfPlane(s, i) == (spec.height >> i) &&
              IOSurfaceGetBytesPerElementOfPlane(s, i) == bpp &&
              IOSurfaceGetBytesPerRowOfPlane(s, i) >= (spec.width >> i) * bpp;
    }
    if (!valid) {
      CFRelease(s);
      return false;
    }
    if (staged) CFRelease(staged);
    staged = s;
    inputSpec = spec;
    return true;
  }
  bool share(const Share &spec) {
    if (spec.op != ShareTextures || spec.format > 1 || !spec.generation ||
        spec.generation <= agreed.generation)
      return false;
    IOSurfaceRef s = apple_port::receive(spec.generation);
    if (!s) return false;
    const bool pq = spec.format == 1;
    const size_t bpp = pq ? 8 : 4;
    const bool valid =
        IOSurfaceGetWidth(s) == spec.width && IOSurfaceGetHeight(s) == spec.height &&
        IOSurfaceGetPlaneCount(s) == 0 && IOSurfaceGetPixelFormat(s) == (pq ? 'RGhA' : 'BGRA') &&
        IOSurfaceGetBytesPerElement(s) == bpp && IOSurfaceGetBytesPerRow(s) >= spec.width * bpp &&
        IOSurfaceGetAllocSize(s) == spec.allocation && spec.allocation <= 128u << 20;
    if (surfaceTexture) glDeleteTextures(1, &surfaceTexture);
    surfaceTexture = 0;
    if (valid) {
      glGenTextures(1, &surfaceTexture);
      glBindTexture(GL_TEXTURE_RECTANGLE, surfaceTexture);
      if (CGLTexImageIOSurface2D(context, GL_TEXTURE_RECTANGLE, pq ? GL_RGBA16F : GL_RGBA8, spec.width,
                                 spec.height, pq ? GL_RGBA : GL_BGRA,
                                 pq ? GL_HALF_FLOAT : GL_UNSIGNED_INT_8_8_8_8_REV, s, 0) != kCGLNoError) {
        glDeleteTextures(1, &surfaceTexture);
        surfaceTexture = 0;
      }
      glBindTexture(GL_TEXTURE_RECTANGLE, 0);
    }
    if (result) CFRelease(result);
    result = valid ? (IOSurfaceRef)CFRetain(s) : nullptr;
    CFRelease(s);
    agreed = spec;
    return surfaceTexture && glGetError() == GL_NO_ERROR;
  }
  bool matches(const Frame &r) const {
    return surfaceTexture && r.width == agreed.width && r.height == agreed.height &&
           r.generation == agreed.generation && r.format == agreed.format && r.colour == agreed.format;
  }
  bool acquire(const Frame &, StreamingImageV1 &) { return false; }
  bool acquire_layer(const Frame &) { return false; }
  bool complete(bool layer, int32_t changed) {
    if (layer) return false;
    if (changed == 1) glFinish();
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
    if ((shared && (layer || !surfaceTexture)) || format > 1) return false;
    auto &target = layer ? overlay : effect;
    const bool resize =
        target.texture.width != frame.width || target.texture.height != frame.height ||
        target.texture.format != format;
    const bool clear = !layer || contents.clear(shared, resize, frame.fresh);
    glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
    if (!shared && !target.texture.bind(frame.width, frame.height, format)) return false;
    if (!target.fbo) glGenFramebuffers(1, &target.fbo);
    glBindFramebuffer(GL_FRAMEBUFFER, target.fbo);
    const GLuint name = shared ? surfaceTexture : target.texture.id;
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
                           shared ? GL_TEXTURE_RECTANGLE : GL_TEXTURE_2D, name, 0);
    if (!target.fbo || glCheckFramebufferStatus(GL_FRAMEBUFFER) != GL_FRAMEBUFFER_COMPLETE) return false;
    // Match the presenter's GL contract between callbacks. Layers retain
    // their private pixels while an overlay is visible, including on redraw.
    for (GLenum cap : {GL_BLEND, GL_SCISSOR_TEST, GL_DEPTH_TEST, GL_STENCIL_TEST, GL_CULL_FACE,
                       GL_RASTERIZER_DISCARD}) glDisable(cap);
    {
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
