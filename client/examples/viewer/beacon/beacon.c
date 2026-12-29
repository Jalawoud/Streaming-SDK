// Center alignment is useful with no renderer present. The optional row
// changes this plugin's own drawing only, once per confirmed selection.
#include "../filter.h"

static atomic_uint visible = 1;
#ifdef BEACON_MENU_PAIR
static atomic_uint shade = 235;
#endif
static int publish, withdraw;
static uint64_t sample_us, selected_us;

static void *connect_hook(const StreamingOpenV1 *info) {
  (void)info;
  publish = withdraw = 0;
  sample_us = selected_us = 0;
  atomic_store(&visible, 1);
#ifdef BEACON_MENU_PAIR
  atomic_store(&shade, 235);
#endif
  return &publish;
}
static int32_t poll_hook(void *p, uint64_t now, StreamingProposalV1 *request,
                         uint8_t *out, uint32_t capacity) {
  (void)p;
  sample_us = now;
  if (withdraw) {
    withdraw = 0;
    return propose(request, out, capacity, 3, "{\"op\":\"withdraw\"}");
  }
  if (publish && (!selected_us || sample_us - selected_us >= 2000000)) {
    publish = 0;
#ifdef BEACON_MENU_PAIR
    return propose(request, out, capacity, 2,
                   "{\"op\":\"contributions\",\"items\":[[\"dot\",\"Toggle dot\"],[\"shade\",\"Toggle shade\"]]}");
#else
    return propose(request, out, capacity, 2,
                   "{\"op\":\"contribute\",\"id\":\"dot\",\"label\":\"Toggle dot\"}");
#endif
  }
  return propose(request, out, capacity, 1, "{\"op\":\"snapshot\"}");
}
static void result(void *p, uint32_t tag, int32_t accepted, const uint8_t *data, size_t n) {
  (void)p;
  if (tag != 1 || !accepted) return;
  View root = reply(data,n);
  publish = same(field(root, "published"), "false");
#ifdef BEACON_MENU_PAIR
  if (same(field(root, "menu_action"), "\"shade\"")) atomic_fetch_xor(&shade, 235 ^ 96);
#endif
  if (same(field(root, "menu_action"), "\"dot\"")) {
    atomic_fetch_xor(&visible, 1);
    // Hide the selection during the viewer's two-second review cooldown.
    selected_us = sample_us;
    withdraw = 1;
  }
}

static int32_t draw(void *p, uint8_t *pixels, size_t size, const StreamingFrameMeta *meta) {
  const Picture *pic = p;
  if (continue_picture(pic, pixels, size, meta)) return -1;
  if (!atomic_load(&visible) || pic->height < 5 || pic->width < 5 ||
      pic->height > size / pic->bytes / pic->width) return 0;
#ifdef BEACON_MENU_PAIR
  const unsigned value = atomic_load(&shade);
#else
  const unsigned value = 235;
#endif
  for (unsigned y = 0; y < 5; ++y) {
    for (unsigned x = 0; x < 5; ++x) {
      if ((x == 0 || x == 4) && (y == 0 || y == 4)) continue;
      const size_t pos = (size_t)(pic->height/2 + y - 2)*pic->width + pic->width/2 + x - 2;
      uint8_t *dst = pixels + pos*pic->bytes;
      if (pic->bytes == 1) *dst = (uint8_t)value;
      else { dst[0] = (uint8_t)(value << 2); dst[1] = (uint8_t)(value >> 6); }
    }
  }
  return 0;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  static const StreamingMediaV1 filter = {
    .version=1, .size=sizeof(filter), .id="core.video-filter.beacon",
    .contract="video-filter/1", .open=start, .close=free, .filter=draw};
  static const StreamingSessionHooksV1 hook = {
    .base={.version=1, .size=sizeof(hook), .id="core.session-hooks.beacon",
      .contract="session-hooks/1", .open=connect_hook, .close=ignore_close},
    .poll=poll_hook, .result=result};
  if (!strcmp(contract,filter.contract)) return &filter;
  if (!strcmp(contract,hook.base.contract)) return &hook.base;
  return NULL;
}
