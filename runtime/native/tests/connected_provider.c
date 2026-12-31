// A minimal private transport user. The trusted viewer owns the connection.
// No system socket APIs, file access, addresses or environment variables.
#include "stream_provider.h"
#include <stdlib.h>
#include <string.h>
#ifdef STREAMING_REVIEW_FIXTURE
#include <time.h>
#endif

typedef struct {
  int step;
  size_t received, sent;
  unsigned attempts;
  uint8_t buffer[STREAMING_TRANSPORT_PEER_MAX_BYTES + 1];
} State;
static void *create(const StreamingOpenV1 *info) {
  return info && !info->window ? calloc(1, sizeof(State)) : NULL;
}
static int32_t offline(void *p, const char *op, const uint8_t *data, size_t n, StreamingWriteV1 write, void *dest) {
  (void)p; (void)op; (void)data; (void)n; (void)write; (void)dest;
  return -1;
}
static int32_t no_offer(void *p, const uint8_t *data, size_t n, const uint8_t *handoff, size_t len,
                         StreamingWriteV1 write, void *dest) {
  (void)handoff; (void)len;
  return offline(p, NULL, data, n, write, dest);
}
static int send_code(const StreamingTransportPeerV1 *peer, uint8_t code) {
  if (!peer || peer->version != 1 || peer->size < sizeof(*peer) ||
      !peer->read || !peer->write || !peer->context) return -1;
  return peer->write(peer->context, &code, 1) == 1 ? 0 : -1;
}
static int receive_code(const StreamingTransportPeerV1 *peer, uint8_t code) {
  uint8_t byte = 0;
#ifdef STREAMING_REVIEW_FIXTURE
  // The operator connects at dispatch time. The peer may not have scheduled
  // its first write yet. Respect the nonblocking retry result.
  for (unsigned i = 0; peer && i < 256; ++i) {
    int32_t n = peer->read(peer->context, &byte, 1);
    if (n != -2) return n == 1 && byte == code ? 0 : -1;
  }
  return -1;
#else
  return peer && peer->read(peer->context, &byte, 1) == 1 && byte == code ? 0 : -1;
#endif
}
static int32_t authorize(void *p, const char *op, const uint8_t *data, size_t n,
                         StreamingWriteV1 write, void *dest, const StreamingTransportPeerV1 *peer) {
#ifdef STREAMING_REVIEW_FIXTURE
  if (p && data && n && (!strcmp(op, "list-apps") || !strcmp(op, "resume-status"))) {
    if (send_code(peer, *op == 'l' ? 'L' : 'R')) return -1;
    return write(dest, (const uint8_t *)op, strlen(op));
  }
  if (p && data && n && !strcmp(op, "probe")) {
    if (send_code(peer, 'P')) return -1;
    // Give the loopback test a bounded window to withdraw its review file.
    struct timespec start, now;
    if (!timespec_get(&start, TIME_UTC)) return -1;
    do {
      if (!timespec_get(&now, TIME_UTC)) return -1;
    } while ((now.tv_sec-start.tv_sec)*1000000000LL + now.tv_nsec-start.tv_nsec < 350000000LL);
    if (send_code(peer, 'Q')) return -1;
    return write(dest, (const uint8_t *)"approved", 8);
  }
#endif
  if (!p || !data || !n || strcmp(op, "authorize") || send_code(peer, 'A') || receive_code(peer, 'H')) return -1;
  const uint8_t ticket[] = {3, 0, 2, 0, 1};
  return write(dest, ticket, sizeof(ticket));
}
static int32_t offer(void *p, const uint8_t *data, size_t n, const uint8_t *ticket, size_t len,
                     StreamingWriteV1 write, void *dest, const StreamingTransportPeerV1 *peer) {
  if (!p || !data || !n || len != 5 || memcmp(ticket, "\3\0\2\0\1", 5) ||
      send_code(peer, 'N') || receive_code(peer, 'R')) return -1;
  const uint8_t description[] = "{\"video\":null}";
  return write(dest, description, sizeof(description)-1);
}
static const StreamingTransportPeerV1 *connection(const StreamingStreamIoV1 *io) {
  if (!io || io->size < sizeof(StreamingConnectedIoV1)) return NULL;
  return ((const StreamingConnectedIoV1 *)io)->peer;
}
static int32_t begin(void *p, const StreamingStreamIoV1 *io) {
  if (io->stopped(io->context) || send_code(connection(io), 'S')) return -1;
  ((State *)p)->step = 1;
  return 0;
}
static int32_t event(void *p, const StreamingStreamIoV1 *io, const uint8_t *json, size_t n) {
  if (((State *)p)->step != 1 || !n || !json || send_code(connection(io), 'E')) return -1;
  ((State *)p)->step = 2;
  return 0;
}
static int32_t pump(void *p, const StreamingStreamIoV1 *io, uint64_t wait) {
  const StreamingTransportPeerV1 *peer = connection(io);
  State *s = p;
  const size_t length = STREAMING_TRANSPORT_PEER_MAX_BYTES;
#ifdef STREAMING_REVIEW_FIXTURE
  // The noninteractive CLI test has no input devices to trigger an event.
  if (s->step == 1) s->step = 2;
#endif
  if (s->step != 2 || !wait || !peer || ++s->attempts > 256) return -1;
  if (s->attempts == 1 &&
      (peer->read(peer->context, s->buffer, 0) != -1 ||
       peer->write(peer->context, s->buffer, 0) != -1 ||
       peer->read(peer->context, s->buffer, length+1) != -1 ||
       peer->write(peer->context, s->buffer, length+1) != -1)) return -1;
  while (s->received < length) {
    int n = peer->read(peer->context, s->buffer + s->received, length - s->received);
    if (n == -2) return 0;
    if (n <= 0 || (size_t)n > length - s->received) return -1;
    for (int i = 0; i < n; ++i) {
      if (s->buffer[s->received] != (uint8_t)(s->received * 7)) return -1;
      ++s->received;
    }
  }
  while (s->sent < length) {
    int n = peer->write(peer->context, s->buffer + s->sent, length - s->sent);
    if (n == -2) return 0;
    if (n <= 0 || (size_t)n > length - s->sent) return -1;
    s->sent += (size_t)n;
  }
  s->step = 3;
  return 1;
}
static void stop(void *p, const StreamingStreamIoV1 *io) {
  if (((State *)p)->step == 3) send_code(connection(io), 'T');
}
#define BASE(role, table) { .version=1, .size=sizeof(table), .contract=role "/1", \
    .id="core." role ".connected", .capabilities=STREAMING_CONNECTED_PEER, .open=create, .close=free }
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  static const StreamingConnectedHostV1 host = {
    .host = {.base=BASE("host-provider", host), .call=offline}, .call_connected=authorize
  };
  static const StreamingConnectedSessionV1 session = {
    .session = {.base=BASE("session-provider", session), .negotiate=no_offer, .start=begin,
                .event=event, .pump=pump, .stop=stop}, .negotiate_connected=offer
  };
  if (!strcmp(contract, host.host.base.contract)) return &host.host.base;
  if (!strcmp(contract, session.session.base.contract)) return &session.session.base;
  return NULL;
}
