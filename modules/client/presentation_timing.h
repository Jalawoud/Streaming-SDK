#pragma once
#include <stdint.h>
#include "policy_stats.h"
#include "repair_budget.h"
#include "qt-vrr/app/streaming/video/ffmpeg-renderers/pacer/vrr/scheduledlead.h"
#include "stream_stats.h"
#include <stdlib.h>
// Session-local, allocation-free timing histories. Keep timestamps in QPC us.
// DXGI refresh references must never be inserted into the independent-flip history.
#define HUD_N 120
typedef struct { uint64_t at; int64_t value; } TimingValue;
typedef struct { TimingValue v[HUD_N]; unsigned next, count; } TimingSeries;
static inline void timing_record(TimingSeries *s, uint64_t at, int64_t value) {
  s->v[s->next] = (TimingValue){at, value};
  s->next = (s->next + 1) % HUD_N;
  if (s->count < HUD_N) ++s->count;
}
static int timing_cmp(const void *a, const void *b) {
  int64_t x = *(const int64_t *)a, y = *(const int64_t *)b;
  return (x > y) - (x < y);
}
static inline unsigned timing_recent(const TimingSeries *s, uint64_t now, int64_t *out) {
  unsigned n = 0;
  for (unsigned i = 0; i < s->count; i++) {
    TimingValue v = s->v[(s->next + HUD_N - s->count + i) % HUD_N];
    if (now >= v.at && now - v.at <= 2000000) out[n++] = v.value;
  }
  return n;
}
typedef struct { uint32_t samples; int32_t median_us, p95_us; } StreamingTimingMetric;
static inline StreamingTimingMetric streaming_quantiles(int64_t *v, unsigned n) {
  if (!n) return (StreamingTimingMetric){0};
  qsort(v, n, sizeof(*v), timing_cmp);
  return (StreamingTimingMetric){n, (int32_t)v[(n-1)/2], (int32_t)v[(95*n+99)/100-1]};
}
static inline StreamingTimingMetric streaming_metric(const TimingSeries *s, uint64_t now) {
  int64_t v[HUD_N]; unsigned n = timing_recent(s, now, v);
  return streaming_quantiles(v,n);
}
static inline void timing_interval(TimingSeries *s, uint64_t *last, uint64_t at) {
  if (at > *last && *last && at - *last <= 2000000) timing_record(s, at, at - *last);
  *last = at;
}
// Fixed V-Sync has two distinct endpoints. Never mix a projected DXGI
// refresh, warm-up, a gated flip or the ungated Composition control.
enum { STREAMING_SYNC_NONE, STREAMING_SYNC_DXGI, STREAMING_SYNC_WARMUP, STREAMING_SYNC_ULLM, STREAMING_SYNC_CONTROL };
typedef struct {
  uint64_t frame, present, decoded, submitted, refresh, display, observed;
  unsigned mode;
} StreamingFixedFrame;
typedef struct {
  StreamingFixedFrame frames[HUD_N];
  uint64_t latest, matched;
  uint32_t mode, period_us;
} StreamingFixedHistory;
typedef struct {
  uint32_t mode, period_us, accepted, late;
  StreamingTimingMetric decoded, submitted, error;
} StreamingFixedStats;
static inline void streaming_fixed_submit(StreamingFixedHistory *h, uint64_t id, uint64_t present,
                                   uint64_t decoded, uint64_t submit, uint64_t refresh) {
  // Timed VRR also needs frame/present correlation for the trace. Its
  // mode stays NONE so it cannot contribute to fixed-refresh statistics.
  h->latest = id;
  h->frames[id % HUD_N] = (StreamingFixedFrame){id,present,decoded,submit,refresh,0,0,h->mode};
}
static inline const char *streaming_match_rejection(const StreamingFixedFrame *f, uint64_t id,
                                             uint64_t present, uint64_t display, uint64_t observed) {
  if (!present || f->frame != id || f->present != present) return "history_id";
  if (f->display) return "duplicate";
  if (!display) return "zero_flip";
  if (display < f->submitted) return "before_submit";
  if (display > observed) return "future";
  if (display - f->submitted > 100000) return "submit_age";
  if (observed - display > 100000) return "observation_age";
  return 0;
}
static inline int streaming_fixed_match(StreamingFixedHistory *h, uint64_t id, uint64_t present,
                                  uint64_t display, uint64_t observed) {
  StreamingFixedFrame *f = &h->frames[id % HUD_N];
  if (streaming_match_rejection(f, id, present, display, observed)) return 0;
  f->display = display;
  f->observed = observed;
  h->matched = id;
  return 1;
}
// The requested buffer can already be spent by the time a picture is
// submitted. Only a matching independent flip measures what remained.
static inline int32_t streaming_vrr_submit_to_flip(const StreamingFixedHistory *h, uint64_t now) {
  if (h->mode || !h->matched) return -1;
  int64_t delays[HUD_N];
  unsigned count=0;
  uint64_t last=0;
  for (unsigned i=0; i<HUD_N; ++i) {
    const StreamingFixedFrame *f = &h->frames[i];
    if (f->mode || !f->display || f->observed > now || h->latest - f->frame >= HUD_N ||
        now - f->display > 2000000) continue;
    delays[count++] = f->display - f->submitted;
    if (f->display > last) last = f->display;
  }
  return last && now-last < 250000 ? streaming_quantiles(delays,count).median_us : -1;
}
static inline StreamingFixedStats streaming_fixed_stats(const StreamingFixedHistory *h, uint64_t now) {
  StreamingFixedStats s = {.mode=h->mode, .period_us=h->period_us};
  if (!h->mode || h->mode == STREAMING_SYNC_WARMUP) return s;
  int64_t decoded[HUD_N], submitted[HUD_N], error[HUD_N];
  unsigned n=0, planned=0;
  uint64_t last=0;
  for (unsigned i=0; i<HUD_N; ++i) {
    const StreamingFixedFrame *f = &h->frames[i];
    if (f->mode != h->mode || h->latest - f->frame >= HUD_N ||
        now < f->submitted || now - f->submitted > 2000000) continue;
    ++s.accepted;
    if (!f->display || f->observed > now || !f->decoded || f->decoded > f->submitted ||
        f->display - f->decoded > INT32_MAX) continue;
    if (f->display > last) last = f->display;
    decoded[n] = f->display - f->decoded;
    submitted[n++] = f->display - f->submitted;
    if (f->refresh && h->period_us && h->mode == STREAMING_SYNC_ULLM) {
      // Quantize to the nearest refresh. A two-refresh source interval
      // (e.g. 116 FPS on 120 Hz) need not have missed its own slot.
      int64_t delta = (int64_t)f->display - (int64_t)f->refresh;
      error[planned++] = delta;
      if (2*delta >= h->period_us) ++s.late;
    }
  }
  if (last && now-last < 250000) {
    s.decoded=streaming_quantiles(decoded,n);
    s.submitted=streaming_quantiles(submitted,n);
    s.error=streaming_quantiles(error,planned);
  } else s.late=0;
  return s;
}
typedef struct {
  uint32_t sequence, rtp, gaps[4];
  unsigned valid, next;
} StreamingVrrCadence;

typedef struct {
  TimingSeries cpu, flip, error, prep;
  uint64_t last_submit, last_flip;
  unsigned busy, early_flips, early_after_hold;
  StreamingFixedHistory fixed;
  StreamingVrrCadence source;
} PresentationTiming;

// A 116 FPS request can carry 30 or 60 FPS pictures. A fixed 8.62 ms
// handoff cap then releases some frames much earlier than their neighbours.
// Only extend the cap after four consecutive slower host intervals. Use
// the shortest one so a single stall can't buy extra time on the decoder.
static inline void streaming_vrr_observe_source(StreamingVrrCadence *c, const uint32_t tags[4]) {
  uint32_t ticks = tags[1] - c->rtp;
  if (!tags[2] || !c->valid || tags[0] - c->sequence != 1 || !ticks || ticks >= 9000) {
    *c = (StreamingVrrCadence){.sequence=tags[0], .rtp=tags[1], .valid=tags[2]};
    return;
  }
  c->sequence = tags[0];
  c->rtp = tags[1];
  c->gaps[c->next] = ticks;
  c->next = (c->next + 1) % 4;
}

// Some independent-flip paths show prepared pictures several ms before
// SetTargetTime. Qualify on repeated matched flips, never on CPU enqueue.
// Once guarded, on-time flips are the desired outcome, not a reason to
// oscillate back to early submission. Requalify after stale feedback/reset.
enum { STREAMING_EARLY_FLIPS = 3, STREAMING_FLIP_STALE_US = 250000 };
static inline void streaming_vrr_observe_flip(PresentationTiming *t, uint64_t target, uint64_t display) {
  if (!t->last_flip || display <= t->last_flip || display-t->last_flip >= STREAMING_FLIP_STALE_US) {
    t->early_flips = 0;
    t->early_after_hold = 0;
  }
  if (t->early_flips < STREAMING_EARLY_FLIPS) {
    // With no startup reserve, a bypassed target may be early by much
    // less than 1 ms. Qualify with the same lead margin used after a hold.
    t->early_flips = target > display && target-display > streaming_vrr_submission_lead_us(t->fixed.period_us)/16
        ? t->early_flips+1 : 0;
  } else if (target > display &&
             target-display > streaming_vrr_submission_lead_us(t->fixed.period_us) / 16) {
    // Some outputs still scan early after the hold qualifies. Keep the
    // same latch lifetime so successful corrections don't toggle the guard.
    // The submission lead stops growing at low refresh rates.
    t->early_after_hold = 1;
  }
}
static inline uint64_t streaming_vrr_latest_gap_us(const StreamingVrrCadence *c) {
  return (uint64_t)c->gaps[(c->next + 3) % 4] * 100 / 9;
}
static inline uint64_t streaming_vrr_early_spacing_us(const PresentationTiming *t,
                                               uint64_t stream_period, uint64_t margin) {
  // Use only consecutive matched flips, ending with the latest submission.
  const StreamingFixedHistory *h = &t->fixed;
  if (h->latest < 2 || h->latest != h->matched || t->last_flip < t->last_submit)
    return stream_period;
  const StreamingFixedFrame *prev = &h->frames[(h->latest - 1) % HUD_N];
  if (prev->frame != h->latest - 1 || !prev->display || prev->display >= t->last_flip ||
      t->last_flip - prev->display > 2 * stream_period) return stream_period;
  // Follow a quarter of the change in upload time, never its absolute
  // cost. A lasting change then moves the phase once, not on every frame.
  const int64_t limit = (int64_t)margin/8;
  int64_t error = ((int64_t)(t->last_flip - t->last_submit) -
                   (int64_t)(prev->display - prev->submitted)) / 4;
  if (error > limit) error = limit;
  if (error < -limit) error = -limit;
  return (uint64_t)((int64_t)stream_period + error);
}
// On an early-flip path this hold is the only thing that applies the
// planned buffer: Windows shows the picture as soon as it is presented.
// Hold until the submission lead before the absolute target. Time spent
// queued before decode is already part of that target, so a backlogged
// picture simply has less (or no) time left to wait. Never cap the hold by
// one stream period minus queue age: with a buffer deeper than one frame,
// most of that queue time is our own previous hold, and the cap released
// every picture early, so the requested buffer never reached the panel.
// queue_age is unused and kept for the existing callers.
static inline uint64_t streaming_vrr_wait_us(const PresentationTiming *t, uint64_t target, uint64_t now,
                                      uint64_t stream_period, uint64_t queue_age) {
  (void)queue_age;
  if (t->early_flips < STREAMING_EARLY_FLIPS || !t->last_flip || now < t->last_flip ||
      now-t->last_flip >= STREAMING_FLIP_STALE_US || !t->fixed.period_us || target <= now ||
      target-now > STREAMING_VRR_QUEUE_HORIZON_US) return 0;
  // Leave Windows a short submission lead (1.6 ms on the measured 120 Hz path).
  const uint64_t period = t->fixed.period_us;
  const uint64_t lead = streaming_vrr_submission_lead_us(period);
  uint64_t wait = target-now > lead ? target-now-lead : 0;
  const uint64_t margin = stream_period > period ? stream_period-period : 0;
  const uint64_t gap = streaming_vrr_latest_gap_us(&t->source);
  uint32_t ticks = t->source.gaps[0];
  for (unsigned i=1; i<4; ++i)
    if (t->source.gaps[i] < ticks) ticks = t->source.gaps[i];
  const uint64_t shortest = ticks * 100 / 9;
  if (t->early_after_hold && t->last_submit && t->last_submit <= now &&
      margin && margin <= lead/2 && gap && gap <= period+lead) {
    // A late decode can shorten the preceding enqueue lead. Avoid
    // immediately switching back to a full lead on an early-flip path.
    // While the latest flip is unreported, a recent gap shorter than
    // one refresh can force the following release early. Cover only
    // the observed shortfall and retain at least 3/4 of the upload lead.
    uint64_t allowance = margin;
    if (t->fixed.latest > t->fixed.matched && shortest && shortest < period)
      allowance += period - shortest;
    const uint64_t reserve = lead - (allowance < lead/4 ? allowance : lead/4);
    const uint64_t spacing = streaming_vrr_early_spacing_us(t, stream_period, margin);
    const uint64_t elapsed = now - t->last_submit;
    if (elapsed < spacing && target-now > reserve) {
      uint64_t hold = spacing-elapsed;
      if (hold > target-now-reserve) hold = target-now-reserve;
      if (hold > wait) wait = hold;
    }
  }
  return wait;
}

// On some independent-flip paths an isolated long interval after fast
// motion costs a whole extra refresh. Use only the immediately preceding
// matched flip and three measured intervals. A steady half-rate source
// should keep its usual lead. Never move the target or add a wait.
static inline uint64_t streaming_vrr_repair_release_us(const PresentationTiming *t,
                                                uint64_t now, uint64_t wait) {
  const StreamingFixedHistory *h = &t->fixed;
  const uint64_t refresh = h->period_us, lead = streaming_vrr_submission_lead_us(refresh);
  if (!wait || !lead || !t->early_after_hold || !t->last_flip || now < t->last_flip ||
      h->latest < 4 || h->matched != h->latest) return wait;
  const uint64_t elapsed = now-t->last_flip+wait;
  const uint64_t limit = 2*refresh-lead;
  if (elapsed <= limit || elapsed > 2*refresh+2*lead) return wait;
  uint64_t end = t->last_flip;
  unsigned fast = 0;
  for (unsigned i=1; i<=3; ++i) {
    const uint64_t id = h->latest-i;
    const StreamingFixedFrame *f = &h->frames[id % HUD_N];
    if (f->frame != id || !f->display || f->display >= end || end-f->display > 3*refresh)
      return wait;
    fast += end-f->display < limit;
    end = f->display;
  }
  if (fast < 2) return wait;
  uint64_t advance = elapsed-limit + lead/4;
  if (advance > lead) advance = lead;
  return wait > advance ? wait-advance : 0;
}

// A rejected repair still presents an original picture. On an early-flip
// display, switching straight back to the requested stream period can
// release it several milliseconds early. Use the real adjacent gap only
// within the repair range. As on the ordinary path, queue time is part of
// the absolute target and never caps the hold. Never extend the hold for an
// old packet: the shared first-packet age limit still applies.
// queued and overlap are unused and kept for the existing callers.
static inline uint64_t streaming_vrr_repair_wait_us(const PresentationTiming *t,
    uint64_t target, uint64_t now, uint64_t stream_period, uint64_t slot_period,
    uint64_t queued, uint64_t received, uint64_t overlap) {
  (void)queued; (void)overlap;
  uint64_t period = slot_period ? slot_period : stream_period;
  uint64_t gap = streaming_vrr_latest_gap_us(&t->source);
  if (!slot_period && gap > period && gap <= STREAMING_REPAIR_AGE_US) period = gap;
  uint64_t wait = streaming_vrr_wait_us(t, target, now, period, 0);
  if (!wait) return 0;
  if (received && received <= now) {
    uint64_t age = now-received;
    uint64_t lead = streaming_vrr_submission_lead_us(t->fixed.period_us);
    if (age >= STREAMING_REPAIR_AGE_US-lead) return 0;
    if (wait > STREAMING_REPAIR_AGE_US-lead-age) wait = STREAMING_REPAIR_AGE_US-lead-age;
  }
  return streaming_vrr_repair_release_us(t, now, wait);
}

// A timer wake can cost more than the 288 us between 116 FPS and 120 Hz.
// Finish only an already qualified hold against QPC. A scheduled repair
// also needs a precise release through transitions to the original picture.
static inline uint64_t streaming_vrr_slot_fine_wait_us(const PresentationTiming *t, uint64_t target,
                                                uint64_t wait, int repair_active) {
  const uint64_t period = t->fixed.period_us;
  if (!wait || !period || !t->last_flip) return 0;
  const uint64_t tight = period + streaming_vrr_submission_lead_us(period);
  const uint64_t gap = streaming_vrr_latest_gap_us(&t->source);
  const int slack = target > t->last_flip && target - t->last_flip > tight &&
                    (!gap || gap > tight);
  if (slack && !repair_active) return 0;
  // When Windows still flips early, a late wake is visible immediately.
  // Limit that path to 10% of one refresh and never more than 1 ms.
  const int wide = !slack && t->early_after_hold;
  const uint64_t window = wide ? period/10 : period/16;
  const uint64_t cap = wide ? 1000 : 500;
  const uint64_t tail = window < cap ? window : cap;
  return wait < tail ? wait : tail;
}

static inline uint64_t streaming_vrr_fine_wait_us(const PresentationTiming *t, uint64_t target,
                                           uint64_t wait) {
  return streaming_vrr_slot_fine_wait_us(t, target, wait, 0);
}

// Fixed-width private binding for the public presentation-timing/1 feed.
// The renderer supplies path and nominal rates; they do not prove panel VRR.
enum { STREAMING_PATH_OFF, STREAMING_PATH_UNAVAILABLE, STREAMING_PATH_GUARDED, STREAMING_PATH_TIMED };
typedef struct {
  uint64_t observed_us, last_flip_us;
  uint32_t path, fps, hz, busy, epoch, handoff; // 0 off, 1 qualifying, 2 display-gated
  StreamingTimingMetric submit, prep, flip, error;
  StreamingPolicyStats policy;
  StreamingStreamStats stream;
  StreamingCaptureStats capture;
  StreamingFixedStats fixed;
} StreamingTimingSnapshot;
// Capture stats also support a submission-only fallback and a longer history.
// Neither can stand in for recent display feedback in a fixed V-Sync comparison.
static inline int streaming_fixed_latency_ready(const StreamingTimingSnapshot *s) {
  if (!s->fixed.decoded.samples || !s->capture.displayed) return 0;
  unsigned endpoint = s->capture.endpoint;
  if (s->fixed.mode == STREAMING_SYNC_DXGI)
    return endpoint == STREAMING_CAPTURE_BOUNDED_REFRESH || endpoint == STREAMING_CAPTURE_REFRESH_ESTIMATE ||
           endpoint == STREAMING_CAPTURE_MODELED_PRESENT;
  return (s->fixed.mode == STREAMING_SYNC_ULLM || s->fixed.mode == STREAMING_SYNC_CONTROL) &&
      (endpoint == STREAMING_CAPTURE_DISPLAY || endpoint == STREAMING_CAPTURE_MODELED_RENDER);
}
static inline StreamingTimingSnapshot streaming_snapshot(const PresentationTiming *t, uint64_t now, uint32_t path,
                                            uint32_t fps, uint32_t hz, uint32_t epoch) {
  StreamingTimingSnapshot s = {.observed_us=now, .last_flip_us=t->last_flip, .path=path,
                        .fps=fps, .hz=hz, .busy=t->busy, .epoch=epoch};
  s.submit=streaming_metric(&t->cpu,now); s.prep=streaming_metric(&t->prep,now);
  s.fixed=streaming_fixed_stats(&t->fixed,now);
  s.handoff = s.fixed.mode == STREAMING_SYNC_WARMUP ? 1 : s.fixed.mode == STREAMING_SYNC_ULLM ? 2 : 0;
  if (path == STREAMING_PATH_TIMED && t->last_flip && now >= t->last_flip && now-t->last_flip < 250000) {
    s.flip=streaming_metric(&t->flip,now); s.error=streaming_metric(&t->error,now);
  }
  return s;
}
