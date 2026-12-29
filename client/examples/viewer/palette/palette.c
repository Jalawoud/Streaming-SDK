// An elapsed-time overlay with an optional row. The focused mapper only
// consumes keys for a displayed row. A selection is never an authorization.
#include "../filter.h"
#include "provider_extensions.h"
#include <stdio.h>

enum { F4 = 61, F5, MAX_LABEL = 96 };
static struct {
  atomic_uint epoch, displayed, choose, step, multiple, selectable, seconds;
  atomic_uchar text[MAX_LABEL + 1];
  unsigned held; // focused mapper only
  // The hook owns the revision. Neither video nor input needs the token.
  uint64_t start;
  size_t position;
  char token[65];
} menu;

static void reset(void *p) {
  (void)p;
  menu.held = 0;
  atomic_store(&menu.step, 0);
  atomic_store(&menu.choose, 0);
}
static void *input(const StreamingOpenV1 *info) {
  (void)info;
  reset(NULL);
  return &menu;
}
static int32_t key(void *p, const StreamingFocusedEventV1 *event,
                   StreamingInputReportV1 *reports, uint32_t capacity) {
  (void)p; (void)reports; (void)capacity;
  const StreamingDesktopEventV1 *e = &event->base;
  if (e->kind == STREAMING_FOCUSED_POLL) return 0;
  if ((e->kind != STREAMING_KEY_UP && e->kind != STREAMING_KEY_DOWN) ||
      (e->code != F4 && e->code != F5)) return STREAMING_DESKTOP_DEFAULT;
  const unsigned bit = e->code == F4 ? 1 : 2;
  if (menu.held & bit) {
    if (e->kind == STREAMING_KEY_UP) menu.held &= ~bit;
    return 0;
  }
  if (e->kind == STREAMING_KEY_UP) return STREAMING_DESKTOP_DEFAULT;
  unsigned displayed = atomic_load(&menu.displayed);
  if (e->code == F4 && atomic_load(&menu.multiple)) atomic_store(&menu.step, 1);
  else if (e->code == F5 && displayed && atomic_load(&menu.selectable))
    atomic_store(&menu.choose, displayed);
  else return STREAMING_DESKTOP_DEFAULT;
  menu.held |= bit;
  return 0;
}

static View row_at(View list, size_t index) {
  if (list.n < 2 || list.p[0] != '[' || list.p[list.n-1] != ']') return (View){0};
  View remaining = {list.p + 1, list.n - 2};
  while (remaining.n) {
    View row = first(remaining);
    if (!index || !row.n) return row;
    if (row.n == remaining.n) break;
    remaining.p += row.n + 1; remaining.n -= row.n + 1;
    --index;
  }
  return (View){0};
}
static void publish(View root) {
  size_t count = 0;
  View list = field(root, "menu");
  item(list, NULL, &count);
  menu.position = count ? menu.position % count : 0;
  View row = row_at(list, menu.position);
  View label = field(row, "label"), token = field(row, "revision");
  // A valid unchanged revision still represents the same displayed row.
  // Polling can outpace drawing, especially on a static stream.
  if (token.n == 66 && menu.token[0] && !memcmp(menu.token, token.p + 1, 64)) {
    atomic_store(&menu.multiple, count > 1);
    return;
  }
  // A compact, unescaped text field is guaranteed by the viewer/1 vocabulary.
  // This tiny sample font displays a '?' for unsupported Unicode characters.
  atomic_fetch_add(&menu.epoch, 1);
  size_t j = 0;
  for (size_t i = 1; i + 1 < label.n && j < MAX_LABEL; ++i) {
    unsigned char c = label.p[i];
    if ((c & 0xc0u) == 0x80u) continue;
    atomic_store(&menu.text[j++], c < 128 ? c : '?');
  }
  atomic_store(&menu.text[j], 0);
  menu.token[0] = 0;
  if (j && token.n == 66) {
    memcpy(menu.token, token.p + 1, 64);
    menu.token[64] = 0;
  }
  atomic_store(&menu.multiple, count > 1);
  atomic_store(&menu.selectable, menu.token[0] != 0);
  atomic_store(&menu.displayed, 0);
  atomic_fetch_add(&menu.epoch, 1);
}
static void close_hook(void *p) { (void)p; publish((View){0}); }
static void *connect_hook(const StreamingOpenV1 *info) {
  (void)info;
  menu.start = menu.position = 0;
  atomic_store(&menu.seconds, 0);
  publish((View){0});
  return &menu;
}
static int32_t poll_hook(void *p, uint64_t now, StreamingProposalV1 *request,
                         uint8_t *out, uint32_t capacity) {
  (void)p;
  if (!menu.start || now < menu.start) menu.start = now;
  atomic_store(&menu.seconds, (unsigned)((now-menu.start)/1000000));
  unsigned choice = atomic_exchange(&menu.choose, 0);
  if (atomic_exchange(&menu.step, 0)) ++menu.position;
  else if (choice && choice == atomic_load(&menu.epoch) && menu.token[0]) {
    char json[128];
    snprintf(json, sizeof(json), "{\"op\":\"activate\",\"revision\":\"%s\"}", menu.token);
    publish((View){0});
    return propose(request, out, capacity, 2, json);
  }
  return propose(request, out, capacity, 1, "{\"op\":\"snapshot\"}");
}
static void result(void *p, uint32_t tag, int32_t accepted, const uint8_t *data, size_t n) {
  (void)p;
  if (tag == 1) publish(accepted ? reply(data,n) : (View){0});
}

// Five three-bit scanlines per glyph. The clock works without a menu peer.
static unsigned glyph(char c) {
  static const unsigned digits[] = {075557,026227,071747,071717,055711,074717,074757,071111,075757,075717};
  static const unsigned letters[] = {
    025755,065656,034443,065556,074647,074644,034553,055755,072227,011152,055655,044447,057755,
    065555,025552,065644,025573,065655,034217,072222,055557,055552,055775,055255,055222,071247
  };
  if (c >= '0' && c <= '9') return digits[c-'0'];
  if (c >= 'a' && c <= 'z') c -= 'a'-'A';
  if (c >= 'A' && c <= 'Z') return letters[c-'A'];
  switch (c) {
    case ' ': return 0; case '-': return 00700; case '.': return 02;
    case '_': return 07; case '+': return 02720; case '!': return 022202;
    case ',': return 024; case '(': return 012221; case ')': return 042224;
    default: return 061202;
  }
}

static void line(const Picture *pic, uint8_t *pixels, const char *text, unsigned row) {
  unsigned s = pic->scale;
  for (unsigned i = 0; text[i] && (i+1)*4*s <= pic->width; ++i) {
    unsigned mask = glyph(text[i]);
    for (unsigned y = 0; y < 5*s; ++y) {
      for (unsigned x = 0; x < 3*s; ++x) {
        if (!(mask & (1u << (14 - (y/s)*3 - x/s)))) continue;
        size_t offset = (size_t)(row*s+y)*pic->width + i*4*s + x;
        uint8_t *dst = pixels + offset*pic->bytes;
        if (pic->bytes == 1) *dst = 220;
        else { dst[0] = 112; dst[1] = 3; }
      }
    }
  }
}
static int32_t draw(void *p, uint8_t *pixels, size_t size, const StreamingFrameMeta *meta) {
  const Picture *pic = p;
  if (continue_picture(pic, pixels, size, meta)) return -1;
  if (!pic->width || pic->height < 13*pic->scale || pic->height > size / pic->bytes / pic->width) return 0;
  char stamp[16], label[MAX_LABEL + 1];
  snprintf(stamp, sizeof(stamp), "T+%u", atomic_load(&menu.seconds));
  line(pic, pixels, stamp, 0);
  const unsigned version = atomic_load(&menu.epoch);
  if (version & 1u) return 0;
  for (unsigned i = 0; i <= MAX_LABEL; ++i) {
    label[i] = (char)atomic_load(&menu.text[i]);
    if (!label[i]) break;
  }
  if (version == atomic_load(&menu.epoch) && label[0]) {
    line(pic, pixels, label, 8);
    atomic_store(&menu.displayed, version);
  }
  return 0;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  static const StreamingMediaV1 filter = {
    .version=1, .size=sizeof(filter), .id="core.video-filter.palette",
    .contract="video-filter/1", .open=start, .close=free, .filter=draw};
  static const StreamingMapperV1 mapper = {
    .base={.version=1, .size=sizeof(mapper), .id="core.desktop-input.palette",
      .contract="desktop-input/1", .capabilities=STREAMING_EXTENDED_ROLE,
      .open=input, .close=ignore_close, .reset=reset}, .map=key};
  static const StreamingSessionHooksV1 hook = {
    .base={.version=1, .size=sizeof(hook), .id="core.session-hooks.palette",
      .contract="session-hooks/1", .open=connect_hook, .close=close_hook},
    .poll=poll_hook, .result=result};
  if (!strcmp(contract,filter.contract)) return &filter;
  if (!strcmp(contract,mapper.base.contract)) return &mapper.base;
  if (!strcmp(contract,hook.base.contract)) return &hook.base;
  return NULL;
}
