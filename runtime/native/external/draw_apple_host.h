#pragma once
#define GL_SILENCE_DEPRECATION
#include <OpenGL/gl.h>
#include <OpenGL/glext.h>
#include "apple_surface.h"

extern "C" bool streaming_metal_take(IOSurfaceRef);
extern "C" bool streaming_metal_pq();
namespace external::drawing {
// SDL's legacy context stays in the viewer. Neither party imports a texture
// name or trusts the other party to supply dimensions or a transfer stride.
class Presenter {
  AppleSurface output;
  bool dimensions(GLuint name, uint32_t w, uint32_t h) {
    if (!glIsTexture(name)) return false;
    glBindTexture(GL_TEXTURE_2D, name);
    GLint width = 0, height = 0;
    glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, GL_TEXTURE_WIDTH, &width);
    glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, GL_TEXTURE_HEIGHT, &height);
    return width == GLint(w) && height == GLint(h);
  }
 public:
  bool open(Host &, const StreamingDrawOpenV1 &info) {
    return info.backend == STREAMING_DRAW_GL21 && info.device;
  }
  bool prepare(const StreamingDrawFrameV1 &, bool) { return true; }
  uint32_t format(const StreamingDrawFrameV1 &f) const { return f.colour; }
  bool read(const StreamingImageV1 &image, uint8_t *rgba, size_t bytes, uint32_t &format) {
    if (image.colour != STREAMING_COLOUR_SRGB || uintptr_t(image.texture) > UINT32_MAX ||
        bytes != pixels(image.width, image.height) ||
        !dimensions(GLuint(uintptr_t(image.texture)), image.width, image.height)) return false;
    format = 0;
    glPushClientAttrib(GL_CLIENT_PIXEL_STORE_BIT);
    if (glGetError()) return false;
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    glPixelStorei(GL_PACK_ALIGNMENT, 4);
    glPixelStorei(GL_PACK_ROW_LENGTH, 0);
    glPixelStorei(GL_PACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_PACK_SKIP_ROWS, 0);
    glGetTexImage(GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    glPopClientAttrib();
    return glGetError() == GL_NO_ERROR;
  }

  bool upload(const StreamingDrawFrameV1 &frame, const uint8_t *rgba, size_t bytes, Region r) {
    if (frame.colour != STREAMING_COLOUR_SRGB || !r.inside(frame.width, frame.height) ||
        bytes != r.bytes()) return false;
    GLint target = 0, kind = 0, name = 0;
    glGetIntegerv(GL_FRAMEBUFFER_BINDING_EXT, &target);
    if (!target || GLuint(target) != uintptr_t(frame.target)) return false;
    glGetFramebufferAttachmentParameterivEXT(GL_FRAMEBUFFER_EXT, GL_COLOR_ATTACHMENT0_EXT,
                                             GL_FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE_EXT, &kind);
    glGetFramebufferAttachmentParameterivEXT(GL_FRAMEBUFFER_EXT, GL_COLOR_ATTACHMENT0_EXT,
                                             GL_FRAMEBUFFER_ATTACHMENT_OBJECT_NAME_EXT, &name);
    if (kind != GL_TEXTURE || !dimensions(name, frame.width, frame.height)) return false;
    glPushClientAttrib(GL_CLIENT_PIXEL_STORE_BIT);
    if (glGetError()) return false;
    glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
    glPixelStorei(GL_UNPACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_UNPACK_SKIP_ROWS, 0);
    glTexSubImage2D(GL_TEXTURE_2D, 0, r.x, frame.height - r.y - r.h, r.w, r.h, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    glPopClientAttrib();
    return glGetError() == GL_NO_ERROR;
  }

  bool eligible(const StreamingDrawFrameV1 &, const StreamingImageV1 &) const { return false; }
  bool layer_eligible(const StreamingDrawFrameV1 &) const { return false; }
  int share(Host &h, Share spec, const StreamingDrawFrameV1 *) {
    if (spec.op != ShareTextures || !(h.callbacks & FilterTarget) || spec.format > 1 ||
        !output.create(spec.width, spec.height, spec.format) || (!spec.format && !output.attach()))
      return 0;
    auto port = IOSurfaceCreateMachPort(output.surface);
    if (!port) return 0;
    spec.allocation = IOSurfaceGetAllocSize(output.surface);
    int accepted =
        streaming_draw_share(h.channel, reinterpret_cast<const uint8_t *>(&spec), UINTPTR_MAX, port);
    mach_port_deallocate(mach_task_self(), port);
    if (accepted == 1)
      std::fprintf(stderr, "[draw] private IOSurface %ux%u %s output only\n", spec.width, spec.height,
                   spec.format ? "RGBA16F PQ" : "BGRA8");
    return accepted;
  }
  bool publish(const StreamingDrawFrameV1 &, const StreamingImageV1 &) { return false; }
  bool retire() { return true; }
  bool consume(const StreamingDrawFrameV1 &f, bool changed) {
    if (!changed) return true;
    if (!output.surface || IOSurfaceGetWidth(output.surface) != f.width ||
        IOSurfaceGetHeight(output.surface) != f.height)
      return false;
    if (f.colour == STREAMING_COLOUR_PQ_BT2020) return streaming_metal_take(output.surface);
    GLint saved = 0;
    glGetIntegerv(GL_FRAMEBUFFER_BINDING_EXT, &saved);
    if (!saved || uintptr_t(saved) != uintptr_t(f.target) || !output.fbo) return false;
    glBindFramebufferEXT(GL_READ_FRAMEBUFFER_EXT, output.fbo);
    glBlitFramebufferEXT(0, 0, f.width, f.height, 0, 0, f.width, f.height, GL_COLOR_BUFFER_BIT, GL_NEAREST);
    glBindFramebufferEXT(GL_FRAMEBUFFER_EXT, saved);
    glFinish();
    return !glGetError();
  }
  bool sample(StreamingLayerSample &) { return false; }
  bool lend_vulkan(const StreamingDrawFrameV1 &, bool) { return false; }
};
} // namespace external::drawing
