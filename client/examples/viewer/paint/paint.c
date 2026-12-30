// Invert every byte of an approved 8-bit frame through bounded FRM1 chunks.
// This probe requests no outgoing channels and never invents source pixels.
#include "../viewer.h"
#include <inttypes.h>
#include <stdio.h>

#define FRAME_LIMIT (16u * 1024u * 1024u)
#define CHUNK_LIMIT (1u << 20)
#define FRM1_HEADER 22u

typedef struct {
  uint32_t phase;
  uint32_t next_tag;
  uint32_t pending_tag;
  uint32_t offset;
  uint32_t chunk_len;
  uint64_t sequence;
  uint64_t size;
  uint8_t *chunk;
  int stopped;
} Paint;

static void *start(const StreamingOpenV1 *info) {
  (void)info;
  Paint *s = calloc(1, sizeof(*s));
  if (s) s->next_tag = 1;
  return s;
}

static void close_paint(void *p) {
  Paint *s = p;
  if (!s) return;
  free(s->chunk);
  free(s);
}

static void fail(Paint *s) {
  free(s->chunk);
  s->chunk = NULL;
  s->chunk_len = 0;
  s->stopped = 1;
}

static int next_tag(Paint *s, uint32_t *tag) {
  if (!s->next_tag) { fail(s); return 0; }
  *tag = s->next_tag++;
  return 1;
}

static int json_request(Paint *s, StreamingProposalV1 *request, uint8_t *out,
                        uint32_t capacity, const char *json) {
  uint32_t tag;
  if (!next_tag(s, &tag)) return STREAMING_HOOK_IDLE;
  const int32_t status = propose(request, out, capacity, tag, json);
  if (status == STREAMING_HOOK_VIEWER) s->pending_tag = tag;
  return status;
}

static void little_u64(uint8_t *out, uint64_t value) {
  for (unsigned i = 0; i < 8; ++i) out[i] = (uint8_t)(value >> (8u * i));
}

static void little_u32(uint8_t *out, uint32_t value) {
  for (unsigned i = 0; i < 4; ++i) out[i] = (uint8_t)(value >> (8u * i));
}

static int binary_request(Paint *s, StreamingProposalV1 *request, uint8_t *out,
                          uint32_t capacity, uint8_t operation) {
  const uint32_t payload = operation == 0 ? 0 : s->chunk_len;
  if (capacity < FRM1_HEADER + payload || !s->chunk_len || s->chunk_len > CHUNK_LIMIT) {
    fail(s);
    return STREAMING_HOOK_IDLE;
  }
  uint32_t tag;
  if (!next_tag(s, &tag)) return STREAMING_HOOK_IDLE;
  const uint8_t commit = operation == 2 && (uint64_t)s->offset + s->chunk_len == s->size;
  memcpy(out, "FRM1", 4);
  out[4] = operation;
  out[5] = commit;
  little_u64(out + 6, s->sequence);
  little_u32(out + 14, s->offset);
  little_u32(out + 18, s->chunk_len);
  if (payload) memcpy(out + FRM1_HEADER, s->chunk, payload);
  *request = (StreamingProposalV1){.tag=tag, .length=FRM1_HEADER + payload};
  s->pending_tag = tag;
  return STREAMING_HOOK_VIEWER;
}

static int32_t poll_paint(void *p, uint64_t now, StreamingProposalV1 *request,
                          uint8_t *out, uint32_t capacity) {
  (void)now;
  Paint *s = p;
  if (s->stopped || s->phase >= 4) return STREAMING_HOOK_IDLE;
  if (s->phase == 0)
    return json_request(s, request, out, capacity, "{\"op\":\"snapshot\"}");
  if (s->phase == 1)
    return json_request(s, request, out, capacity, "{\"op\":\"frameinfo\"}");
  if (s->phase == 2) return binary_request(s, request, out, capacity, 0);
  if (s->phase == 3) return binary_request(s, request, out, capacity, 2);
  return STREAMING_HOOK_IDLE;
}

static void result(void *p, uint32_t tag, int32_t ok, const uint8_t *data, size_t n) {
  Paint *s = p;
  if (!ok || tag != s->pending_tag) { fail(s); return; }
  if (s->phase == 0) {
    View root = reply(data, n);
    if (!root.n) { fail(s); return; }
    s->phase = 1;
    return;
  }
  if (s->phase == 1) {
    View root = reply(data, n);
    View seq = field(root, "sequence"), size = field(root, "size");
    const uint64_t frame_size = number(size);
    if (!root.n || !same(field(root, "version"), "1") || !seq.n || !size.n ||
        !number(seq) || !frame_size || frame_size > FRAME_LIMIT ||
        !number(field(root, "width")) || !number(field(root, "height")) ||
        number(field(root, "bits")) != 8) {
      fail(s);
      return;
    }
    s->sequence = number(seq);
    s->size = frame_size;
    s->chunk_len = frame_size > CHUNK_LIMIT ? CHUNK_LIMIT : (uint32_t)frame_size;
    s->chunk = malloc(s->chunk_len);
    if (!s->chunk) { fail(s); return; }
    s->phase = 2;
    return;
  }
  if (s->phase == 2) {
    if (!data || n != s->chunk_len) { fail(s); return; }
    for (uint32_t i = 0; i < s->chunk_len; ++i) s->chunk[i] = (uint8_t)~data[i];
    s->phase = 3;
    return;
  }
  if (s->phase == 3) {
    View root = reply(data, n);
    if (!root.n || !same(field(root, "accepted"), "true")) { fail(s); return; }
    const uint64_t end = (uint64_t)s->offset + s->chunk_len;
    if (end > s->size) { fail(s); return; }
    if (end == s->size) {
      free(s->chunk);
      s->chunk = NULL;
      s->phase = 4;
      return;
    }
    s->offset = (uint32_t)end;
    const uint64_t remaining = s->size - end;
    s->chunk_len = remaining > CHUNK_LIMIT ? CHUNK_LIMIT : (uint32_t)remaining;
    s->phase = 2;
    return;
  }
  fail(s);
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  static const StreamingSessionHooksV1 hook = {
    .base={.version=1, .size=sizeof(hook), .id="core.session-hooks.paint",
      .contract="session-hooks/1", .open=start, .close=close_paint},
    .poll=poll_paint, .result=result};
  return !strcmp(contract, hook.base.contract) ? &hook.base : NULL;
}
