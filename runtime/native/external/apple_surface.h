#pragma once
#include <OpenGL/OpenGL.h>
#include <IOSurface/IOSurface.h>
#include <OpenGL/CGLIOSurface.h>
#include <OpenGL/gl.h>
#include <OpenGL/glext.h>

// Trusted allocation only. No dimensions, handles or pitches from the peer.
struct AppleSurface {
  IOSurfaceRef surface = nullptr;
  GLuint tex = 0, fbo = 0;
  CGLContextObj context = nullptr;

  AppleSurface() = default;
  AppleSurface(const AppleSurface &) = delete;
  AppleSurface &operator=(const AppleSurface &) = delete;
  ~AppleSurface() { reset(); }
  void reset() {
    if (context && CGLGetCurrentContext() == context) {
      if (fbo)
        glDeleteFramebuffersEXT(1, &fbo);
      if (tex)
        glDeleteTextures(1, &tex);
    }
    if (surface)
      CFRelease(surface);
    surface = nullptr;
    tex = fbo = 0;
    context = nullptr;
  }
  bool create(uint32_t w, uint32_t h, bool pq) {
    reset();
    if (!w || !h || w > 8192 || h > 8192 || uint64_t(w) * h > 16777216)
      return false;
    int64_t bpp = pq ? 8 : 4;
    int64_t args[] = {w, h, bpp, pq ? 'RGhA' : 'BGRA',
                      int64_t(IOSurfaceAlignProperty(kIOSurfaceBytesPerRow, w * bpp))};
    const void *keys[] = {kIOSurfaceWidth, kIOSurfaceHeight, kIOSurfaceBytesPerElement, kIOSurfacePixelFormat,
                          kIOSurfaceBytesPerRow};
    const void *values[5];
    for (int i = 0; i < 5; i++)
      values[i] = CFNumberCreate(nullptr, kCFNumberSInt64Type, &args[i]);
    auto props = CFDictionaryCreate(nullptr, keys, values, 5, &kCFTypeDictionaryKeyCallBacks,
                                    &kCFTypeDictionaryValueCallBacks);
    surface = IOSurfaceCreate(props);
    CFRelease(props);
    for (auto v : values)
      CFRelease(v);
    return surface && IOSurfaceGetAllocSize(surface) <= (128u << 20);
  }
  bool attach() {
    if (!surface || !(context = CGLGetCurrentContext()))
      return false;
    GLint saved = 0, bound = 0;
    glGetIntegerv(GL_FRAMEBUFFER_BINDING_EXT, &saved);
    glGetIntegerv(GL_TEXTURE_BINDING_RECTANGLE_ARB, &bound);
    glGenTextures(1, &tex);
    glBindTexture(GL_TEXTURE_RECTANGLE_ARB, tex);
    auto err =
        CGLTexImageIOSurface2D(context, GL_TEXTURE_RECTANGLE_ARB, GL_RGBA8, IOSurfaceGetWidth(surface),
                               IOSurfaceGetHeight(surface), GL_BGRA, GL_UNSIGNED_INT_8_8_8_8_REV, surface, 0);
    glBindTexture(GL_TEXTURE_RECTANGLE_ARB, bound);
    if (err)
      return false;
    glGenFramebuffersEXT(1, &fbo);
    glBindFramebufferEXT(GL_FRAMEBUFFER_EXT, fbo);
    glFramebufferTexture2DEXT(GL_FRAMEBUFFER_EXT, GL_COLOR_ATTACHMENT0_EXT, GL_TEXTURE_RECTANGLE_ARB, tex, 0);
    const bool ok = fbo && glCheckFramebufferStatusEXT(GL_FRAMEBUFFER_EXT) == GL_FRAMEBUFFER_COMPLETE_EXT;
    glBindFramebufferEXT(GL_FRAMEBUFFER_EXT, saved);
    return ok && !glGetError();
  }
};
