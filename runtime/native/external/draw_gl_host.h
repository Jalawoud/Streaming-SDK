#pragma once
#include "draw_vk.h"
#define GL_GLEXT_PROTOTYPES
#include <GL/gl.h>
#include <GL/glext.h>

namespace external::drawing {

// draw_gl.c binds the designated target and normalizes unpack state before
// each callback. Pixel pack state belongs to the application. Restore it
// before returning even when a readback fails.
class Presenter {
  VulkanUpload vk;
  bool vulkan = false;
  bool layer = false;
  size_t index = 0;

  static bool dimensions(GLuint name, uint32_t w, uint32_t h) {
    if (!glIsTexture(name)) return false;
    glBindTexture(GL_TEXTURE_2D, name);
    GLint width = 0, height = 0;
    glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, GL_TEXTURE_WIDTH, &width);
    glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, GL_TEXTURE_HEIGHT, &height);
    return width == GLint(w) && height == GLint(h);
  }

 public:
  bool open(const Host &, const StreamingDrawOpenV1 &info) {
    vulkan = info.backend == STREAMING_DRAW_VULKAN;
    if (vulkan) return vk.open(info.device);
    return info.backend == STREAMING_DRAW_OPENGL && info.device;
  }

  bool prepare(const StreamingDrawFrameV1 &frame, bool overlay) {
    layer = overlay;
    index = 0;
    return !vulkan || vk.prepare_read(frame);
  }

  uint32_t format(const StreamingDrawFrameV1 &frame) const { return vulkan ? vk.format(frame) : 0; }

  bool read(const StreamingImageV1 &image, uint8_t *rgba, size_t bytes, uint32_t &format) {
    if (vulkan) return vk.read(index++, image, rgba, bytes, format);
    if (image.colour != STREAMING_COLOUR_SRGB || bytes != pixels(image.width, image.height) ||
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
    glGetTexImage(GL_TEXTURE_2D, 0, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    glPixelStorei(GL_PACK_SKIP_ROWS, y);
    glPixelStorei(GL_PACK_SKIP_PIXELS, x);
    glPixelStorei(GL_PACK_ROW_LENGTH, line);
    glPixelStorei(GL_PACK_ALIGNMENT, alignment);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, pbo);
    return glGetError() == GL_NO_ERROR;
  }

  bool upload(const StreamingDrawFrameV1 &frame, const uint8_t *rgba, size_t bytes) {
    if (vulkan) return vk.upload(frame, rgba, bytes, layer);
    if (frame.colour != STREAMING_COLOUR_SRGB || bytes != pixels(frame.width, frame.height)) return false;
    GLint target = 0, kind = 0, name = 0;
    glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &target);
    if (!target || GLuint(target) != uintptr_t(frame.target)) return false;
    glGetFramebufferAttachmentParameteriv(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
                                          GL_FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, &kind);
    glGetFramebufferAttachmentParameteriv(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
                                          GL_FRAMEBUFFER_ATTACHMENT_OBJECT_NAME, &name);
    if (kind != GL_TEXTURE || !dimensions(name, frame.width, frame.height)) return false;
    glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, frame.width, frame.height, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
    return glGetError() == GL_NO_ERROR;
  }
};

} // namespace external::drawing
