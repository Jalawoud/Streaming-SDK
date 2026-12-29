#pragma once

namespace external::drawing {

// ES lacks glGetTexImage. Only attach the caller's already checked
// texture, and leave the draw binding and original read framebuffer alone.
inline bool read_es(GLuint texture, GLsizei width, GLsizei height, uint8_t *rgba) {
  GLint saved = 0;
  GLuint fbo = 0;
  glGetIntegerv(GL_READ_FRAMEBUFFER_BINDING, &saved);
  glGenFramebuffers(1, &fbo);
  if (!fbo) return false;
  glBindFramebuffer(GL_READ_FRAMEBUFFER, fbo);
  glFramebufferTexture2D(GL_READ_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, texture, 0);
  bool complete = glCheckFramebufferStatus(GL_READ_FRAMEBUFFER) == GL_FRAMEBUFFER_COMPLETE;
  if (complete) glReadPixels(0, 0, width, height, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
  glBindFramebuffer(GL_READ_FRAMEBUFFER, saved);
  glDeleteFramebuffers(1, &fbo);
  return complete;
}

} // namespace external::drawing
