// Propose a lower gain after a loud sample. The client applies this policy
// locally on future packets. Nothing is held up for a round-trip.
#include "../viewer.h"

typedef struct { int stopped, quiet, next; } Tamer;

static void *start(const StreamingOpenV1 *info) {
  (void)info;
  return calloc(1, sizeof(Tamer));
}

static int32_t poll_tamer(void *p, uint64_t now, StreamingProposalV1 *request,
                          uint8_t *out, uint32_t capacity) {
  (void)now;
  Tamer *s = p;
  if (s->stopped) return STREAMING_HOOK_IDLE;
  if (s->next != s->quiet) {
    const char *mix = s->next ?
        "{\"op\":\"mix\",\"gain\":50,\"balance\":0,\"mono\":false,\"ceiling\":12000}" :
        "{\"op\":\"mix\",\"gain\":100,\"balance\":0,\"mono\":false,\"ceiling\":32768}";
    return propose(request, out, capacity, 2, mix);
  }
  return propose(request, out, capacity, 1, "{\"op\":\"snapshot\"}");
}

// Signed decimal integers from a checked, bounded viewer snapshot.
static int peak(View values) {
  if (values.n < 3 || values.p[0] != '[' || values.p[values.n-1] != ']') return -1;
  int highest = 0;
  size_t i = 1;
  while (i < values.n-1) {
    if (values.p[i] == '-') ++i;
    size_t first_digit = i;
    int value = 0;
    while (i < values.n-1 && values.p[i] >= '0' && values.p[i] <= '9') {
      value = value * 10 + (values.p[i++] - '0');
      if (value > 32768) return -1;
    }
    if (i == first_digit) return -1;
    if (value > highest) highest = value;
    if (i < values.n-1 && values.p[i++] != ',') return -1;
  }
  return highest;
}

static void result(void *p, uint32_t tag, int32_t ok, const uint8_t *data, size_t n) {
  Tamer *s = p;
  View root = reply(data, n);
  if (!ok || !root.n) { s->stopped = 1; return; }
  if (tag == 2) {
    if (same(field(root, "accepted"), "true")) s->quiet = s->next;
    return;
  }
  View block = field(root, "samples");
  if (block.n && number(field(block, "rate"))) {
    int value = peak(field(block, "pcm"));
    if (value > 16000) s->next = 1;
    if (value >= 0 && value < 8000) s->next = 0;
  }
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  static const StreamingSessionHooksV1 hook = {
    .base={.version=1, .size=sizeof(hook), .id="core.session-hooks.quiet",
      .contract="session-hooks/1", .open=start, .close=free},
    .poll=poll_tamer, .result=result};
  return !strcmp(contract, hook.base.contract) ? &hook.base : NULL;
}
