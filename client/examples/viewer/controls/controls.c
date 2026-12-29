// A nonblocking six-key command menu. Only the host can approve effects.
#include "../viewer.h"
#include "provider_extensions.h"
#include <stdio.h>

enum { F6 = 63, F7, F8, F9, F10, F11 };
static struct {
  atomic_uint command;
  int held;
  // The private hook thread owns everything below this line.
  int known, visible, brightness;
  uint64_t revision;
  unsigned handle;
  char version[65];
} menu;

static void *start(const StreamingOpenV1 *info) { (void)info; return &menu; }
static void reset(void *p) { (void)p; menu.held = 0; atomic_store(&menu.command, 0); }
static void *connect_menu(const StreamingOpenV1 *info) {
  menu.known = 0;
  menu.handle = 0;
  menu.version[0] = 0;
  atomic_store(&menu.command, 0);
  return start(info);
}

static int32_t key(void *p, const StreamingFocusedEventV1 *event,
                   StreamingInputReportV1 *reports, uint32_t capacity) {
  (void)p; (void)reports; (void)capacity;
  const StreamingDesktopEventV1 *e = &event->base;
  if (e->kind == STREAMING_FOCUSED_POLL) return 0;
  if (e->code < F6 || e->code > F11) return STREAMING_DESKTOP_DEFAULT;
  if (e->kind == STREAMING_KEY_UP) menu.held = 0;
  if (e->kind == STREAMING_KEY_DOWN && !menu.held) {
    menu.held = 1;
    atomic_store(&menu.command, e->code);
  }
  return 0;
}

static int32_t poll_menu(void *p, uint64_t now, StreamingProposalV1 *proposal,
                         uint8_t *out, uint32_t capacity) {
  (void)p; (void)now;
  const unsigned cmd = atomic_exchange(&menu.command, 0);
  char json[256];
  const char *body = NULL;
  switch (cmd) {
    case F6: body = "{\"op\":\"settings\",\"patch\":{\"video\":{\"stats\":true}}}"; break;
    case F7: body = "{\"op\":\"reconnect\",\"patch\":{\"video\":{\"kbps\":23500}}}"; break;
    case F8:
      if (!menu.known) break;
      snprintf(json, sizeof(json), "{\"op\":\"visibility\",\"revision\":%llu,\"visible\":%s}",
               (unsigned long long)menu.revision, menu.visible ? "false" : "true");
      body = json;
      break;
    case F9: body = "{\"op\":\"disconnect\"}"; break;
    case F10: body = "{\"op\":\"end\"}"; break;
    case F11:
      if (!menu.handle || !menu.version[0]) break;
      snprintf(json, sizeof(json), "{\"op\":\"set\",\"handle\":%u,\"revision\":\"%s\",\"value\":%d}",
               menu.handle, menu.version, menu.brightness == 205 ? 112 : 205);
      body = json;
      break;
  }
  return propose(proposal, out, capacity, body ? cmd : 0, body ? body : "{\"op\":\"snapshot\"}");
}

static void result(void *p, uint32_t tag, int32_t accepted, const uint8_t *data, size_t size) {
  (void)p;
  if (tag != 0 && tag != F8) return;
  View root = accepted ? reply(data, size) : (View){0};
  View revision = field(root, "revision");
  menu.known = revision.n > 0;
  menu.revision = number(revision);
  menu.visible = same(field(root, "visible"), "true");
  menu.handle = 0;
  size_t count = 0;
  View row = item(field(root, "fields"), NULL, &count);
  View token = field(row, "revision");
  if (count == 1 && token.n == 66) {
    memcpy(menu.version, token.p + 1, 64);
    menu.version[64] = 0;
    menu.handle = (unsigned)number(field(row, "handle"));
    menu.brightness = (int)number(field(row, "value"));
  }
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  static const StreamingMapperV1 input = {
    .base={.version=1, .size=sizeof(input), .id="core.desktop-input.controls",
      .contract="desktop-input/1", .capabilities=STREAMING_EXTENDED_ROLE,
      .open=start, .close=ignore_close, .reset=reset}, .map=key};
  static const StreamingSessionHooksV1 hook = {
    .base={.version=1, .size=sizeof(hook), .id="core.session-hooks.controls",
      .contract="session-hooks/1", .open=connect_menu, .close=ignore_close},
    .poll=poll_menu, .result=result};
  if (!strcmp(contract, input.base.contract)) return &input.base;
  if (!strcmp(contract, hook.base.contract)) return &hook.base;
  return NULL;
}
