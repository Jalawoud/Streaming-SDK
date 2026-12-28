#pragma once
#include <stdint.h>
#include <string.h>

// Five seconds at the fastest supported refresh, with the same spare
// capacity as the display history. All storage is allocated at open.
enum { STREAMING_DELAY_WINDOW_US = 5000000, STREAMING_DELAY_COUNT = 5032 };

typedef struct {
    uint64_t time;
    uint32_t delay, base;
} StreamingDelaySample;

typedef struct {
    StreamingDelaySample samples[STREAMING_DELAY_COUNT];
    uint32_t delays[STREAMING_DELAY_COUNT], bases[STREAMING_DELAY_COUNT];
    unsigned head, count;
    uint64_t last;
} StreamingFifoLatency;

static inline unsigned streaming_delay_position(const uint32_t *values, unsigned n, uint32_t value)
{
    unsigned lo = 0;
    while (lo < n) {
        unsigned mid = lo+(n-lo)/2;
        if (values[mid] < value) lo = mid+1;
        else n = mid;
    }
    return lo;
}

static inline void streaming_delay_remove(uint32_t *values, unsigned n, uint32_t value)
{
    unsigned i = streaming_delay_position(values,n,value);
    memmove(values+i,values+i+1,(n-i-1)*sizeof(*values));
}

static inline void streaming_delay_insert(uint32_t *values, unsigned n, uint32_t value)
{
    unsigned i = streaming_delay_position(values,n,value);
    memmove(values+i+1,values+i,(n-i)*sizeof(*values));
    values[i] = value;
}

static inline void streaming_delay_observe(StreamingFifoLatency *w, uint64_t time, uint32_t delay, uint32_t base)
{
    if (!time || time <= w->last) return;
    while (w->count && (w->count == STREAMING_DELAY_COUNT ||
           time-w->samples[w->head].time >= STREAMING_DELAY_WINDOW_US)) {
        const StreamingDelaySample old = w->samples[w->head];
        streaming_delay_remove(w->delays,w->count,old.delay);
        streaming_delay_remove(w->bases,w->count,old.base);
        w->head = (w->head+1)%STREAMING_DELAY_COUNT;
        --w->count;
    }
    // Keep the offset at which each original would have no extra delay.
    // This lets the ramp account for increases since that flip, without
    // subtracting the same stale P95 overshoot again on every picture.
    w->samples[(w->head+w->count)%STREAMING_DELAY_COUNT] = (StreamingDelaySample){time,delay,base};
    streaming_delay_insert(w->delays,w->count,delay);
    streaming_delay_insert(w->bases,w->count,base);
    ++w->count;
    w->last = time;
}

// Nearest rank: at most floor(N/20) samples can exceed the allowance.
static inline unsigned streaming_delay_p95(const StreamingFifoLatency *w)
{
    return w->count ? w->delays[w->count-1-w->count/20] : 0;
}
