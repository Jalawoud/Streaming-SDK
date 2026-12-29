#pragma once
#include "viewer.h"
#include "support_provider.h"

// Both overlays opt into the video-filter chain. The host supplies at most
// one continuation, owned by the open filter, in either execution mode.
static _Atomic(const StreamingSupportedV1 *) pending;
STREAMING_MEDIA_EXPORT int32_t streaming_support_v1(const char *contract,
    const StreamingSupportedV1 *next, uint32_t count) {
  if (strcmp(contract, "video-filter/1") || count != 1 || !next || !next->table ||
      !next->context || strcmp(contract, next->contract)) return -1;
  atomic_store(&pending, next);
  return 0;
}
typedef struct {
  unsigned width, height, bytes, scale;
  const StreamingSupportedV1 *next;
} Picture;
static void *start(const StreamingOpenV1 *info) {
  const StreamingSupportedV1 *next = atomic_exchange(&pending, NULL);
  Picture *pic = malloc(sizeof(*pic));
  unsigned scale = info->height / 170;
  if (pic) *pic = (Picture){info->width, info->height, 1u + !!(info->format & STREAMING_FORMAT_TEN_BIT),
                             !scale ? 1u : scale > 5 ? 5u : scale, next};
  return pic;
}
static int32_t continue_picture(const Picture *pic, uint8_t *pixels, size_t size, const StreamingFrameMeta *meta) {
  if (!pic->next) return 0;
  const StreamingMediaV1 *api = pic->next->table;
  return api->filter ? api->filter(pic->next->context, pixels, size, meta) : -1;
}
