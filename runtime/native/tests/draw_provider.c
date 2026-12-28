// One library behind three contracts, sharing state through plain statics.
// The Rust loader test opens it without any graphics device.
#include "draw_provider.h"

static int moves;

static void *start(const StreamingOpenV1 *info) {
  const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)info;
  if (info->size < sizeof(*open) || !open->device || open->backend != STREAMING_DRAW_D3D11 || !info->width) return NULL;
  return &moves;
}
static void *start_input(const StreamingOpenV1 *info) { (void)info; return &moves; }
static void finish(void *p) { (void)p; }
static int32_t layer(void *p, const StreamingDrawFrameV1 *f, StreamingLayerV1 *l) { (void)p; return f && l ? 1 : 0; }
static void viewport(void *p, StreamingViewportV1 *v) { (void)p; v->source[2] = 0.5f; v->destination[2] = 0.25f; }
static int32_t redraw(void *p, uint64_t now) { (void)now; return *(int *)p != 0; }
static int32_t read_image(void *p, uint64_t now, StreamingSourceImageV1 *out) { (void)p; (void)now; return out ? 1 : 0; }
static int32_t input(void *p, const StreamingDesktopEventV1 *e, StreamingDesktopReportV1 *out, uint32_t n) {
  (void)e; (void)out; (void)n;
  ++*(int *)p;
  return STREAMING_DESKTOP_DEFAULT;
}

static const StreamingDrawMediaV1 drawing = {
  .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(drawing), .id = "core.video-draw.test",
           .contract = "video-draw/1", .capabilities = STREAMING_DRAW_PICTURE, .open = start, .close = finish},
  .layer = layer, .viewport = viewport, .redraw = redraw,
};
static const StreamingSourceMediaV1 source = {
  .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(source), .id = "core.video-source.test",
           .contract = "video-source/1", .open = start, .close = finish},
  .read = read_image,
};
static const StreamingMediaV1 mapper = {
  .version = STREAMING_MEDIA_ABI, .size = sizeof(mapper), .id = "core.desktop-input.test",
  .contract = "desktop-input/1", .open = start_input, .close = finish, .reset = finish, .desktop = input,
};

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  if (!strcmp(contract, "video-draw/1")) return &drawing.base;
  if (!strcmp(contract, "video-source/1")) return &source.base;
  if (!strcmp(contract, "desktop-input/1")) return &mapper;
  return NULL;
}
