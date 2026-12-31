#pragma once
#include "draw_vk.h"
#define GL_GLEXT_PROTOTYPES
#include <GL/gl.h>
#include <GL/glext.h>
#include "draw_gl_read.h"
#include "draw_export_gl.h"
#include <thread>

namespace external::drawing {

// draw_gl.c binds the designated target and normalizes unpack state before
// each callback. Pixel pack state belongs to the application. Restore it
// before returning even when a readback fails.
class Presenter {
  SharedGL pair;
  GLuint target_fbo = 0;
  void *owner_context = nullptr;
  VulkanUpload vk;
  bool vulkan = false, es = false, legacy = false;
  bool layer = false;
  size_t index = 0;

  bool dimensions(GLuint name, uint32_t w, uint32_t h) {
    if (!glIsTexture(name)) return false;
    glBindTexture(GL_TEXTURE_2D, name);
    if (es) {
      // Texture level queries are core from ES 3.1. On ES 3.0 validate
      // the trusted compositor's rectangle by probing its far corner with
      // a zero-area update. ES rejects offsets beyond the texture extent,
      // and no pixel is read or written. Both transfers specify w and h.
      GLint major = 0, minor = 0;
      glGetIntegerv(GL_MAJOR_VERSION, &major);
      glGetIntegerv(GL_MINOR_VERSION, &minor);
      if (major < 3) return false;
      if (major == 3 && minor == 0) {
        glTexSubImage2D(GL_TEXTURE_2D, 0, w, h, 0, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
        return glGetError() == GL_NO_ERROR;
      }
    }
    GLint width = 0, height = 0;
    glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, GL_TEXTURE_WIDTH, &width);
    glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, GL_TEXTURE_HEIGHT, &height);
    return width == GLint(w) && height == GLint(h);
  }

 public:
  ~Presenter() {
    if (owner_context && SDL_GL_GetCurrentContext() == owner_context) {
      if (target_fbo) glDeleteFramebuffers(1, &target_fbo);
      pair.reset();
    }
  }

  // Only the ordinary, single-picture effect is eligible. Keep history,
  // overlay, chain, ES and Vulkan layouts on their existing checked path.
  bool desktop() const {
    return !vulkan && !es && !legacy && owner_context && SDL_GL_GetCurrentContext() == owner_context;
  }

  void surfaces(unsigned *names) const {
    names[0] = pair.input;
    names[1] = pair.output;
    names[2] = target_fbo;
  }

  bool eligible(const StreamingDrawFrameV1 &f, const StreamingImageV1 &image) const {
    return desktop() && image.texture && image.colour == STREAMING_COLOUR_SRGB && f.colour == STREAMING_COLOUR_SRGB;
  }

  int share(Host &host, Share spec) {
#if __has_include(<vulkan/vulkan_core.h>)
    if (target_fbo) glDeleteFramebuffers(1, &target_fbo);
    target_fbo = 0;
    pair.reset();
    if (!pair.load(SDL_GL_GetProcAddress, spec.device)) return 0;
    GLint major = 0, minor = 0;
    glGetIntegerv(GL_MAJOR_VERSION, &major);
    glGetIntegerv(GL_MINOR_VERSION, &minor);
    if (major < 4 || (major == 4 && minor < 4)) return 0;
    // Some Vulkan ICDs change the calling thread's GL dispatch on teardown.
    // Keep all allocator operations off the presenter's current context.
    DrawFd input, output;
    std::thread allocate([&] {
      ExportGL exporter;
      if (exporter.open(spec.device) && exporter.allocate(spec, input))
        exporter.allocate(spec, output);
    });
    allocate.join();
    if (input.fd < 0 || output.fd < 0) return 0;
    pair.spec = spec;
    DrawFd a, b;
    a.fd = fcntl(input.fd, F_DUPFD_CLOEXEC, 3);
    b.fd = fcntl(output.fd, F_DUPFD_CLOEXEC, 3);
    if (a.fd < 0 || b.fd < 0 || !pair.attach(pair.input, a) || !pair.attach(pair.output, b)) return 0;
    GLint previous = 0;
    glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &previous);
    glGenFramebuffers(1, &target_fbo);
    if (!target_fbo) return 0;
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, target_fbo);
    glFramebufferTexture2D(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, pair.output, 0);
    bool complete = glCheckFramebufferStatus(GL_DRAW_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
    glBindFramebuffer(GL_DRAW_FRAMEBUFFER, previous);
    if (!complete) return 0;
    // Clear the entire visible allocation before sharing. Never export
    // an existing decoder surface, backbuffer or application texture.
    glClearTexImage(pair.input, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
    glClearTexImage(pair.output, 0, GL_RGBA, GL_UNSIGNED_BYTE, nullptr);
    glFinish();
    if (glGetError() != GL_NO_ERROR) return 0;
    return streaming_draw_share(host.channel, reinterpret_cast<const uint8_t *>(&spec), input.fd, output.fd);
#else
    return 0;
#endif
  }

  bool publish(const StreamingImageV1 &image) {
    GLuint src = GLuint(uintptr_t(image.texture));
    if (uintptr_t(image.texture) > UINT32_MAX || !dimensions(src, image.width, image.height)) return false;
    if (src != pair.input)
      glCopyImageSubData(src, GL_TEXTURE_2D, 0, 0, 0, 0, pair.input, GL_TEXTURE_2D, 0, 0, 0, 0,
                         image.width, image.height, 1);
    // Complete the previous output read and this input write before
    // handing off ownership. Never wait on a worker-supplied GL fence.
    glFinish();
    return glGetError() == GL_NO_ERROR;
  }

  bool consume(const StreamingDrawFrameV1 &frame, bool changed) {
    if (!changed) return true;
    GLint target = 0, type = 0, name = 0;
    glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &target);
    if (!target || GLuint(target) != uintptr_t(frame.target)) return false;
    if (GLuint(target) == target_fbo) return true;
    glGetFramebufferAttachmentParameteriv(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
        GL_FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, &type);
    glGetFramebufferAttachmentParameteriv(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
        GL_FRAMEBUFFER_ATTACHMENT_OBJECT_NAME, &name);
    if (type != GL_TEXTURE || !dimensions(name, frame.width, frame.height)) return false;
    glCopyImageSubData(pair.output, GL_TEXTURE_2D, 0, 0, 0, 0, name, GL_TEXTURE_2D, 0, 0, 0, 0,
                       frame.width, frame.height, 1);
    return glGetError() == GL_NO_ERROR;
  }

  bool open(const Host &, const StreamingDrawOpenV1 &info) {
    owner_context = SDL_GL_GetCurrentContext();
    vulkan = info.backend == STREAMING_DRAW_VULKAN;
    if (vulkan) return vk.open(info.device);
    es = info.backend == STREAMING_DRAW_GLES;
    legacy = info.backend == STREAMING_DRAW_GL21;
    return (es || legacy || info.backend == STREAMING_DRAW_OPENGL) && info.device;
  }

  bool prepare(const StreamingDrawFrameV1 &frame, bool overlay) {
    layer = overlay;
    index = 0;
    return !vulkan || vk.prepare_read(frame);
  }

  uint32_t format(const StreamingDrawFrameV1 &frame) const { return vulkan ? vk.format(frame) : 0; }

  bool read(const StreamingImageV1 &image, uint8_t *rgba, size_t bytes, uint32_t &format) {
    if (vulkan) return vk.read(index++, image, rgba, bytes, format);
    if (image.colour != STREAMING_COLOUR_SRGB || uintptr_t(image.texture) > UINT32_MAX ||
        bytes != pixels(image.width, image.height) ||
        !dimensions(GLuint(uintptr_t(image.texture)), image.width, image.height)) return false;
    format = 0;
    GLint pbo, alignment, line, x, y;
    glGetIntegerv(GL_PIXEL_PACK_BUFFER_BINDING, &pbo);
    glGetIntegerv(GL_PACK_ALIGNMENT, &alignment);
    glGetIntegerv(GL_PACK_ROW_LENGTH, &line);
    glGetIntegerv(GL_PACK_SKIP_PIXELS, &x);
    glGetIntegerv(GL_PACK_SKIP_ROWS, &y);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    glPixelStorei(GL_PACK_ALIGNMENT, 4);
    glPixelStorei(GL_PACK_ROW_LENGTH, 0);
    glPixelStorei(GL_PACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_PACK_SKIP_ROWS, 0);
    bool complete = true;
    if (es) complete = read_es(GLuint(uintptr_t(image.texture)), image.width, image.height, rgba);
    else glGetTexImage(GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    glPixelStorei(GL_PACK_SKIP_ROWS, y);
    glPixelStorei(GL_PACK_SKIP_PIXELS, x);
    glPixelStorei(GL_PACK_ROW_LENGTH, line);
    glPixelStorei(GL_PACK_ALIGNMENT, alignment);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, pbo);
    return glGetError() == GL_NO_ERROR && complete;
  }

  bool upload(const StreamingDrawFrameV1 &frame, const uint8_t *rgba, size_t bytes) {
    if (vulkan) return vk.upload(frame, rgba, bytes, layer);
    if (frame.colour != STREAMING_COLOUR_SRGB || bytes != pixels(frame.width, frame.height)) return false;
    GLint target = 0, kind = 0, name = 0;
    glGetIntegerv(legacy ? GL_FRAMEBUFFER_BINDING_EXT : GL_DRAW_FRAMEBUFFER_BINDING, &target);
    if (!target || GLuint(target) != uintptr_t(frame.target)) return false;
    auto attachment = [this](GLenum field, GLint *value) {
      if (legacy) glGetFramebufferAttachmentParameterivEXT(GL_FRAMEBUFFER_EXT, GL_COLOR_ATTACHMENT0_EXT, field, value);
      else glGetFramebufferAttachmentParameteriv(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, field, value);
    };
    attachment(GL_FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, &kind);
    attachment(GL_FRAMEBUFFER_ATTACHMENT_OBJECT_NAME, &name);
    if (kind != GL_TEXTURE || !dimensions(name, frame.width, frame.height)) return false;
    glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, frame.width, frame.height, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    return glGetError() == GL_NO_ERROR;
  }
};

} // namespace external::drawing
