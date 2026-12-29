// Independent OpenGL callback. Show the last actual stream picture in place
// of the current one. Its layer then copies that result over part of a panel.
#define GL_GLEXT_PROTOTYPES
#include <GL/gl.h>
#include "draw_provider.h"

static void *start(const StreamingOpenV1 *info) {
  const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)info;
  return info && !info->window && info->size >= sizeof(*open) &&
         open->backend == STREAMING_DRAW_OPENGL ? open->device : NULL;
}
static void finish(void *p) { (void)p; }

static int valid(const StreamingDrawFrameV1 *frame, const StreamingImageV1 *image, uint64_t id) {
  return image && !image->name && image->id == id && image->colour == STREAMING_COLOUR_SRGB &&
         image->width == frame->width && image->height == frame->height && image->texture &&
         image->texture == image->view && glIsTexture((GLuint)(uintptr_t)image->view);
}

static int32_t copy(void *p, const StreamingDrawFrameV1 *frame, int layer) {
  const StreamingImageV1 *picture = streaming_find_image(frame, STREAMING_IMAGE_PICTURE, NULL);
  const StreamingImageV1 *previous = streaming_find_image(frame, STREAMING_IMAGE_PREVIOUS, NULL);
  if (!frame->target || frame->context != p || frame->colour != STREAMING_COLOUR_SRGB ||
      !valid(frame, picture, frame->id)) return -1;
  // Frame 3 is generated, so frame 4 must still see frame 2. No history
  // reaches a layer, nor is any left after the reset before frame 5.
  if (layer || frame->id < 2 || frame->id == 5) {
    if (previous) return -1;
  } else {
    if (!valid(frame, previous, frame->id == 2 ? 1 : 2)) return -1;
    picture = previous;
  }
  GLuint src;
  GLint old;
  glGetIntegerv(GL_READ_FRAMEBUFFER_BINDING, &old);
  glGenFramebuffers(1, &src);
  glBindFramebuffer(GL_READ_FRAMEBUFFER, src);
  glFramebufferTexture2D(GL_READ_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D,
                         (GLuint)(uintptr_t)picture->view, 0);
  glBlitFramebuffer(0, 0, frame->width, frame->height, 0, 0, frame->width, frame->height,
                    GL_COLOR_BUFFER_BIT, GL_NEAREST);
  glBindFramebuffer(GL_READ_FRAMEBUFFER, (GLuint)old);
  glDeleteFramebuffers(1, &src);
  return glGetError() == GL_NO_ERROR ? 1 : -1;
}

static int32_t effect(void *p, const StreamingDrawFrameV1 *frame) {
  return copy(p, frame, 0);
}
static uint32_t flags(uint64_t id) {
  return id % 2 ? STREAMING_LAYER_BACK : STREAMING_LAYER_CURSOR;
}
static int32_t layer(void *p, const StreamingDrawFrameV1 *frame, StreamingLayerV1 *out) {
  if (frame->id > 0 && frame->id < 5 && (frame->fresh || out->flags != flags(frame->id - 1)))
    return -1;
  *out = (StreamingLayerV1){sizeof(*out), flags(frame->id), {.25f, 0, .5f, 1}};
  return copy(p, frame, 1);
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
  static const StreamingDrawMediaV1 api = {
    .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(api), .id = "core.video-draw.history",
             .contract = "video-draw/1", .capabilities = STREAMING_DRAW_PREVIOUS | STREAMING_DRAW_PICTURE,
             .open = start, .close = finish},
    .layer = layer, .effect = effect,
  };
  return &api.base;
}
