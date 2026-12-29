// A test menu with three rows. Deliberately has no socket, launcher pipe,
// raw controller, game identifier or out-of-band input to choose an action.
#include "viewer.h"
#include <stdio.h>

static struct {
  unsigned kbps, options, row, open, selection;
  atomic_uint pixels;
} panel;

static void *begin(const StreamingOpenV1 *info) {
  (void)info;
  atomic_store(&panel.pixels, 0);
  panel.kbps = panel.options = panel.row = panel.open = panel.selection = 0;
  return &panel;
}
static void result(void *ctx, uint32_t tag, int32_t accepted, const uint8_t *data, size_t size) {
  (void)ctx;
  if (tag != 1) return;
  View root = accepted ? reply(data, size) : (View){0};
  View profile = field(root, "profile"), actions = field(root, "navigation");
  size_t fields = 0, values = 0;
  item(root, "", &fields);
  item(profile, "", &values);
  uint64_t kbps = number(field(profile, "kbps"));
  // This fixture expects only version, profile, and navigation. No peer
  // activity, app identity, raw buttons or arbitrary settings belong here.
  if (fields != 3 || values != 3 || !actions.n || !kbps || kbps > 60000) {
    panel.open = panel.selection = 0;
    atomic_store(&panel.pixels, 0);
    return;
  }
  panel.kbps = (unsigned)kbps;
  panel.options = same(field(profile, "vsync"), "true") |
                  (same(field(profile, "vrr"), "true") << 1);
  if (same(actions, "[\"open\"]")) {
    panel.open = 1;
    panel.row = 0;
  } else if (panel.open && same(actions, "[\"down\"]")) {
    panel.row = (panel.row + 1) % 3;
  } else if (panel.open && same(actions, "[\"select\"]")) {
    panel.selection = panel.row + 1;
  } else if (!same(actions, "[]")) {
    panel.open = 0;
  }
  unsigned pixels = (panel.kbps / 1000) | (panel.options << 8) | (panel.row << 10);
  atomic_store(&panel.pixels, panel.open ? pixels : 0);
}
static int32_t poll_menu(void *ctx, uint64_t now, StreamingProposalV1 *request,
                         uint8_t *out, uint32_t capacity) {
  (void)ctx; (void)now;
  unsigned action = panel.selection;
  panel.selection = 0;
  if (action == 1) {
    char update[96];
    snprintf(update, sizeof(update), "{\"op\":\"reconnect\",\"patch\":{\"video\":{\"kbps\":%u}}}",
             panel.kbps + 3500);
    return propose(request, out, capacity, 2, update);
  }
  if (action == 2) return propose(request, out, capacity, 2, "{\"op\":\"disconnect\"}");
  if (action == 3) return propose(request, out, capacity, 2, "{\"op\":\"end\"}");
  return propose(request, out, capacity, 1, "{\"op\":\"snapshot\"}");
}

static int32_t draw(void *ctx, uint8_t *pixels, size_t size, const StreamingFrameMeta *meta) {
  (void)ctx; (void)meta;
  unsigned value = atomic_load(&panel.pixels);
  if (!value || size < 64 * 16) return 0;
  memset(pixels, 205, value & 255);
  if (value & 256) pixels[64] = 206;
  if (value & 512) pixels[128] = 207;
  pixels[192 + (value >> 10)] = 208;
  return 0;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  static const StreamingMediaV1 picture = {
    .version=1, .size=sizeof(picture), .id="core.video-filter.pilot", .contract="video-filter/1",
    .open=begin, .close=ignore_close, .filter=draw};
  static const StreamingSessionHooksV1 hook = {
    .base={.version=1, .size=sizeof(hook), .id="core.session-hooks.pilot",
      .contract="session-hooks/1", .open=begin, .close=ignore_close},
    .poll=poll_menu, .result=result};
  if (!strcmp(contract, picture.contract)) return &picture;
  if (!strcmp(contract, hook.base.contract)) return &hook.base;
  return NULL;
}
