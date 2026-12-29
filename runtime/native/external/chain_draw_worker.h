#pragma once
#include "chain_worker.h"

// Only the wrapper's private software device is accessible here. An effect
// may choose its own output surface (for example, an intermediate texture).
namespace external::chain {
inline bool upload(const StreamingDrawFrameV1 &f, const uint8_t *pixels, uint32_t format) {
#ifdef _WIN32
  using drawing::d3d::ComPtr;
  auto *view = static_cast<ID3D11RenderTargetView *>(f.target);
  auto *context = static_cast<ID3D11DeviceContext *>(f.context);
  if (!view || !context || !drawing::d3d::packed(format)) return false;
  ComPtr<ID3D11Resource> resource;
  ComPtr<ID3D11Texture2D> texture;
  view->GetResource(&resource);
  if (!resource || FAILED(resource.As(&texture)) ||
      !drawing::d3d::matches(texture.Get(), f.width, f.height, DXGI_FORMAT(format))) return false;
  context->OMSetRenderTargets(0, nullptr, nullptr);
  context->UpdateSubresource(texture.Get(), 0, nullptr, pixels, f.width * 4, 0);
  context->OMSetRenderTargets(1, &view, nullptr);
  return true;
#else
  const auto id = uintptr_t(f.target);
  if (format > 1 || id > UINT32_MAX || !glIsFramebuffer(GLuint(id))) return false;
  GLint old_fbo = 0, old_texture = 0;
  glGetIntegerv(GL_DRAW_FRAMEBUFFER_BINDING, &old_fbo);
  glGetIntegerv(GL_TEXTURE_BINDING_2D, &old_texture);
  glBindFramebuffer(GL_DRAW_FRAMEBUFFER, GLuint(id));
  GLint type = 0, target = 0;
  glGetFramebufferAttachmentParameteriv(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
      GL_FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, &type);
  if (type == GL_TEXTURE)
    glGetFramebufferAttachmentParameteriv(GL_DRAW_FRAMEBUFFER, GL_COLOR_ATTACHMENT0,
        GL_FRAMEBUFFER_ATTACHMENT_OBJECT_NAME, &target);
  glBindFramebuffer(GL_DRAW_FRAMEBUFFER, old_fbo);
  if (!target) return false;
  glBindTexture(GL_TEXTURE_2D, target);
  GLint width = 0, height = 0;
  glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, GL_TEXTURE_WIDTH, &width);
  glGetTexLevelParameteriv(GL_TEXTURE_2D, 0, GL_TEXTURE_HEIGHT, &height);
  const bool valid = width == GLint(f.width) && height == GLint(f.height);
  if (valid) {
    glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
    glPixelStorei(GL_UNPACK_ROW_LENGTH, 0);
    glPixelStorei(GL_UNPACK_SKIP_PIXELS, 0);
    glPixelStorei(GL_UNPACK_SKIP_ROWS, 0);
    glTexSubImage2D(GL_TEXTURE_2D, 0, 0, 0, width, height, GL_RGBA,
                    format ? GL_UNSIGNED_INT_2_10_10_10_REV : GL_UNSIGNED_BYTE, pixels);
  }
  glBindTexture(GL_TEXTURE_2D, old_texture);
  return valid && glGetError() == GL_NO_ERROR;
#endif
}

int32_t effect(void *ctx, const StreamingDrawFrameV1 *frame) try {
  auto *s = Scope::active;
  if (!s || s->op != drawing::PaintEffect || !s->draw || !frame ||
      s->draw->frame != frame->frame || s->draw->images != frame->images ||
      s->draw->image_count != frame->image_count || s->draw->width != frame->width ||
      s->draw->height != frame->height || s->draw->context != frame->context) return -1;
  Bytes pixels(drawing::pixels(frame->width, frame->height));
  if (pixels.empty()) return -1;
  const auto result = s->invoke(ctx, nullptr, 0, pixels.data(), pixels.size(), 1);
  if (result != 1) return result;
  return upload(*frame, pixels.data(), s->format) ? 1 : -1;
} catch (...) {
  return -1;
}
} // namespace external::chain
