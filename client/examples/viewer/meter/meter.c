// Three horizontal luma bars, one pixel per millisecond. A missing provider
// leaves its own row empty. The base arrival series never needs either peer.
#include "../viewer.h"

static struct {
  atomic_uint rtt, pacing, audio, visible;
  uint64_t now, last_audio, last_pacing;
} series;

static void stop(void *p) {
  (void)p;
  atomic_store(&series.visible, 0);
  atomic_store(&series.rtt, 0);
  atomic_store(&series.pacing, 0);
  atomic_store(&series.audio, 0);
  series.now = series.last_audio = series.last_pacing = 0;
}
static void *observe(const StreamingOpenV1 *info) { (void)info; stop(NULL); return &series; }

static void arrival(void *p, const StreamingArrivalV1 *event, const uint8_t *payload) {
  (void)p; (void)payload;
  atomic_store(&series.rtt, event->rtt_ms);
}
static int32_t poll_meter(void *p, uint64_t now, StreamingProposalV1 *request,
                          uint8_t *out, uint32_t capacity) {
  (void)p;
  series.now = now;
  if (now - series.last_audio > 1000000) atomic_store(&series.audio, 0);
  if (now - series.last_pacing > 1000000) atomic_store(&series.pacing, 0);
  return propose(request, out, capacity, 1, "{\"op\":\"snapshot\"}");
}
static void update(View root, const char *source, const char *key,
                   atomic_uint *sample, uint64_t *last) {
  View row = item(field(root, source), NULL, NULL);
  if (!row.n) return;
  atomic_store(sample, number(field(row, key)) / 1000);
  *last = series.now;
}
static void result(void *p, uint32_t tag, int32_t accepted, const uint8_t *data, size_t n) {
  (void)p; (void)tag;
  View root = accepted ? reply(data, n) : (View){0};
  atomic_store(&series.visible, same(field(root, "visible"), "true"));
  if (!root.n) return;
  update(root, "pacing", "buffer_us", &series.pacing, &series.last_pacing);
  update(root, "audio", "buffered_us", &series.audio, &series.last_audio);

}

typedef struct { unsigned width, height, ten, brightness; } Picture;
static void *start(const StreamingOpenV1 *info) {
  const char *value = streaming_setting(info->settings, "brightness");
  Picture *p = value ? calloc(1,sizeof(*p)) : NULL;
  if (p) *p = (Picture){info->width, info->height, !!(info->format & STREAMING_FORMAT_TEN_BIT), (unsigned)atoi(value)};
  return p;
}
STREAMING_MEDIA_EXPORT int streaming_apply_setting_v1(void *context, const char *key, const char *value) {
  const int n = atoi(value);
  if (strcmp(key,"brightness") || n < 32 || n > 235) return 0;
  ((Picture *)context)->brightness = (unsigned)n;
  return 1;
}
static int32_t draw(void *p, uint8_t *pixels, size_t size, const StreamingFrameMeta *frame) {
  (void)frame;
  const Picture *pic = p;
  const size_t stride = (size_t)pic->width * (pic->ten + 1);
  if (!atomic_load(&series.visible) || pic->height < 12 || size < 12*stride) return 0;
  const unsigned samples[] = {atomic_load(&series.rtt),atomic_load(&series.pacing),atomic_load(&series.audio)};
  for (unsigned y=0; y<12; ++y) {
    if (y % 4 == 3) continue;
    for (unsigned x=0; x<samples[y/4] && x<pic->width; ++x) {
      uint8_t *dst = pixels + y*stride + x*(pic->ten+1);
      if (pic->ten) { dst[0] = (uint8_t)(pic->brightness << 2); dst[1] = (uint8_t)(pic->brightness >> 6); }
      else *dst = (uint8_t)pic->brightness;
    }
  }
  return 0;
}
STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
  static const StreamingMediaV1 picture = {
    .version=1, .size=sizeof(picture), .id="core.video-filter.meter",
    .contract="video-filter/1", .open=start, .close=free, .filter=draw};
  static const StreamingSessionHooksV1 hook = {
    .base={.version=1, .size=sizeof(hook), .id="core.session-hooks.meter",
      .contract="session-hooks/1", .open=observe, .close=stop},
    .arrival=arrival, .poll=poll_meter, .result=result};
  if (!strcmp(contract,picture.contract)) return &picture;
  if (!strcmp(contract,hook.base.contract)) return &hook.base;
  return NULL;
}
