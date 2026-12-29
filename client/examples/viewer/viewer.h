#pragma once
#include "session_hooks.h"
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

static int propose(StreamingProposalV1 *p, uint8_t *out, uint32_t capacity,
                   uint32_t tag, const char *json) {
  size_t n = strlen(json);
  if (!n || n > capacity || n > 1024) return STREAMING_HOOK_IDLE;
  memcpy(out, json, n);
  *p = (StreamingProposalV1){.tag=tag, .length=(uint32_t)n};
  return STREAMING_HOOK_VIEWER;
}
static inline void ignore_close(void *p) { (void)p; }

// Read just the host's compact JSON values without borrowing past result().
// This is a bounded decoder for viewer/1 responses, not a generic parser.
typedef struct { const uint8_t *p; size_t n; } View;

static inline int same(View v, const char *text) {
  return v.n && v.n == strlen(text) && memcmp(v.p, text, v.n) == 0;
}
static inline View first(View body) {
  size_t depth = 0;
  int quoted = 0;
  for (size_t i = 0; i < body.n; ++i) {
    const uint8_t c = body.p[i];
    if (quoted && c == 92) { ++i; continue; }
    if (c == '"') quoted = !quoted;
    else if (!quoted) {
      if (c == '[' || c == '{') ++depth;
      else if (c == ']' || c == '}') {
        if (!depth) return (View){0};
        --depth;
      } else if (!depth && (c == ',' || c == ':')) return (View){body.p, i};
    }
  }
  return depth || quoted ? (View){0} : body;
}
static inline View item(View v, const char *key, size_t *count) {
  const int object = key != NULL;
  if (v.n < 2 || v.p[0] != (object ? '{' : '[') || v.p[v.n-1] != (object ? '}' : ']'))
    return (View){0};
  View body = {v.p + 1, v.n - 2}, last = {0};
  while (body.n) {
    int match = 0;
    if (object) {
      View name = first(body);
      if (name.n < 2 || name.n >= body.n || body.p[name.n] != ':') return (View){0};
      match = same((View){name.p + 1, name.n - 2}, key);
      body.p += name.n + 1; body.n -= name.n + 1;
    }
    last = first(body);
    if (!last.n) return (View){0};
    if (match) return last;
    if (count) ++*count;
    if (last.n == body.n) break;
    body.p += last.n + 1; body.n -= last.n + 1;
  }
  return object ? (View){0} : last;
}
static inline View field(View v, const char *key) { return item(v, key, NULL); }
static inline uint64_t number(View v) {
  uint64_t n = 0;
  for (size_t i = 0; i < v.n; ++i) {
    unsigned digit = (unsigned)v.p[i] - '0';
    if (digit > 9 || n > (UINT64_MAX - digit)/10) return 0;
    n = n*10 + digit;
  }
  return n;
}
static View reply(const uint8_t *data, size_t n) {
  View v = {data, n};
  return data && n <= 131072 && same(field(v,"version"),"1") ? v : (View){0};
}
