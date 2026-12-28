// Built once per mapper by the routing test in desktop.rs, which sets its ID and
// what it does with keys B, C and everything else.
#include "../media_provider.h"
#include "../support_provider.h"
#include <stdio.h>

static int state;
int32_t streaming_support_v1(const char *contract, const StreamingSupportedV1 *next, uint32_t count) {
  (void)contract;
  return streaming_supported(next, count, 0)->context ? 0 : -1;
}
static void *start(const StreamingOpenV1 *info) { (void)info; return &state; }
static void nothing(void *p) { (void)p; }
static int32_t desktop(void *p, const StreamingDesktopEventV1 *e, StreamingDesktopReportV1 *out, uint32_t capacity) {
  (void)p; (void)capacity;
  FILE *f = fopen(LOG, "a");
  fprintf(f, "%s%s%s ", NAME, e->flags & STREAMING_INPUT_WATCH ? "?" : "", e->flags & STREAMING_INPUT_LAYER ? "!" : "");
  fclose(f);
  const int32_t result = e->kind == STREAMING_KEY_DOWN && e->code == 5 ? KEY_B : e->kind == STREAMING_KEY_DOWN && e->code == 6 ? KEY_C : OTHER;
  if (result == 1) out[0] = (StreamingDesktopReportV1){STREAMING_SEND_KEY, 0, 90, e->kind == STREAMING_KEY_DOWN};
  return result;
}
const StreamingMediaV1 *streaming_get_media_v1(void) {
  static const StreamingMediaV1 table = {.version = STREAMING_MEDIA_ABI, .size = sizeof(table), .id = "core.desktop-input." NAME,
    .contract = "desktop-input/1", .open = start, .close = nothing, .reset = nothing, .desktop = desktop};
  return &table;
}
