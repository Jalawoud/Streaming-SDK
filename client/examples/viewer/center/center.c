// A stereo accessibility preset independent of other contributors.
// This hook requests no decoded audio, counters or network routes.
#include "../viewer.h"

static void *start(const StreamingOpenV1 *info) {
  (void)info;
  return calloc(1, sizeof(int));
}

static int32_t poll_preset(void *p, uint64_t now, StreamingProposalV1 *request,
                           uint8_t *out, uint32_t capacity) {
  (void)now;
  const int stage = *(int *)p;
  if (!stage) return propose(request, out, capacity, 1, "{\"op\":\"snapshot\"}");
  if (stage == 1)
    return propose(request, out, capacity, 2,
      "{\"op\":\"mix\",\"gain\":100,\"balance\":0,\"mono\":true,\"ceiling\":32768}");
  return STREAMING_HOOK_IDLE;
}

static void result(void *p, uint32_t tag, int32_t ok, const uint8_t *data, size_t n) {
  View root = reply(data, n);
  *(int *)p = ok && root.n && tag == 1 && !field(root, "samples").n ? 1 : 2;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  static const StreamingSessionHooksV1 hook = {
    .base={.version=1, .size=sizeof(hook), .id="core.session-hooks.center",
      .contract="session-hooks/1", .open=start, .close=free},
    .poll=poll_preset, .result=result};
  return !strcmp(contract, hook.base.contract) ? &hook.base : NULL;
}
