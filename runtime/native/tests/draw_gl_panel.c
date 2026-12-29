// A pointer-sensitive panel showing the SDK's pattern source. This fixture
// uses the public provider API without access to the runtime or its renderer.
#define GL_GLEXT_PROTOTYPES
#include <GL/gl.h>
#include "draw_provider.h"

static void *start(const StreamingOpenV1 *info) {
  const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)info;
  return info->size >= sizeof(*open) && open->backend == STREAMING_DRAW_OPENGL ? open->device : NULL;
}
static void finish(void *p) { (void)p; }
static int32_t layer(void *p, const StreamingDrawFrameV1 *frame, StreamingLayerV1 *out) {
  const StreamingImageV1 *image = streaming_find_image(frame, STREAMING_IMAGE_SOURCE, "core.video-source.pattern");
  if (!image) return 0; // the source worker may still be preparing its first image
  if (p != frame->context || !frame->target || !image->view ||
      image->width != 64 || image->height != 64 || image->id != 1 ||
      frame->colour != STREAMING_COLOUR_SRGB || image->colour != STREAMING_COLOUR_SRGB) return -1;
  *out = (StreamingLayerV1){sizeof(*out), STREAMING_LAYER_POINTER | STREAMING_LAYER_FOCUS, {.5f, 0, .5f, 1}};
  GLuint src = 0;
  glGenFramebuffers(1, &src);
  glBindFramebuffer(GL_READ_FRAMEBUFFER, src);
  glFramebufferTexture2D(GL_READ_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, (GLuint)(uintptr_t)image->view, 0);
  glBlitFramebuffer(0, 0, image->width, image->height, frame->width / 2, 0, frame->width, frame->height,
                    GL_COLOR_BUFFER_BIT, GL_NEAREST);
  glDeleteFramebuffers(1, &src);
  return 1;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
  static const StreamingDrawMediaV1 api = {
    .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(api), .id = "core.video-draw.panel",
             .contract = "video-draw/1", .open = start, .close = finish},
    .layer = layer,
  };
  return &api.base;
}
