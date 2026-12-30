// A warmer picture. Written without a thought for any other effect.
#include "draw_quad.h"

static void finish(void *context) {
  quad_close((Quad *)context);
  free(context);
}
static void *start(const StreamingOpenV1 *info) {
  DrawDevice *device = lent_device(info);
  Quad *quad = device ? (Quad *)calloc(1, sizeof(*quad)) : NULL;
#ifdef WARM_IDENTITY_CONTROL
  const char *colour = "";
#else
  const char *colour = "c.b *= 0.5;";
#endif
  if (quad && quad_open(quad, device, colour)) return quad;
  if (quad) finish(quad);
  return NULL;
}
static int32_t effect(void *context, const StreamingDrawFrameV1 *frame) {
  const StreamingImageV1 *picture = streaming_find_image(frame, STREAMING_IMAGE_PICTURE, NULL);
  const float whole[4] = {0, 0, 1, 1};
  if (!picture) return 0;
  quad_draw((Quad *)context, frame->context, picture->view, whole, whole, 0);
  return 1;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
  static const StreamingDrawMediaV1 table = {
    .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(table), .id = "core.video-draw.warm",
             .contract = "video-draw/1", .open = start, .close = finish},
    .effect = effect,
  };
  return &table.base;
}
