// Sample mean luma without a writable frame, presenter handle or peer.
// The next snapshot's local correlation tag is one plus the previous mean.
// Zero means no picture yet. Nothing is sent to a remote server.
#include "../viewer.h"

typedef struct { uint32_t next; int stopped; } Meter;

static void *start(const StreamingOpenV1 *info) {
  (void)info;
  return calloc(1, sizeof(Meter));
}

static int32_t poll_meter(void *p, uint64_t now, StreamingProposalV1 *request,
                          uint8_t *out, uint32_t capacity) {
  (void)now;
  Meter *s = p;
  if (s->stopped) return STREAMING_HOOK_IDLE;
  return propose(request, out, capacity, s->next, "{\"op\":\"snapshot\"}");
}

static void result(void *p, uint32_t tag, int32_t ok, const uint8_t *data, size_t n) {
  (void)tag;
  Meter *s = p;
  View root = reply(data, n);
  if (!ok || !root.n) { s->stopped = 1; return; }
  View image = field(root, "picture");
  if (!image.n) return;
  View values = field(image, "yuv");
  if (number(field(image, "width")) != 64 || number(field(image, "height")) != 36 ||
      values.n < 3 || values.p[0] != '[' || values.p[values.n - 1] != ']') return;
  uint32_t sum = 0;
  size_t pos = 1;
  for (unsigned i = 0; i < 64 * 36 * 3; ++i) {
    if (pos >= values.n || values.p[pos] < '0' || values.p[pos] > '9') return;
    unsigned value = 0;
    while (pos < values.n && values.p[pos] >= '0' && values.p[pos] <= '9') {
      value = 10 * value + values.p[pos++] - '0';
      if (value > 1023) return;
    }
    if (i % 3 == 0) sum += value;
    if (pos >= values.n ||
        values.p[pos++] != (i == 64 * 36 * 3 - 1 ? ']' : ',')) return;
  }
  if (pos == values.n) s->next = 1 + sum / (64 * 36);
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  static const StreamingSessionHooksV1 hook = {
    .base={.version=1, .size=sizeof(hook), .id="core.session-hooks.light",
      .contract="session-hooks/1", .open=start, .close=free},
    .poll=poll_meter, .result=result};
  return !strcmp(contract, hook.base.contract) ? &hook.base : NULL;
}
