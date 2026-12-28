// Direct measurement of the production source clock on recorded decisions.
// No display model, fabricated GPU costs, or feedback from future frames.
#include "../core_deadline.h"
#include <inttypes.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv)
{
    const int original = argc == 2 && !strcmp(argv[1], "--v1");
    const int buffered = argc == 2 && !strcmp(argv[1], "--buffered");
    if (argc > 1 && !original && !buffered) return 1;
    StreamingPlayout clock = {0};
    StreamingFifoClock fifo = {0};
    StreamingFifoBuffer buffer = {0};
    struct sample { uint64_t base, gpu, sampled; } slots[2] = {0};
    unsigned current = 0, lead = 0, tolerance = 0;
    StreamingWholeTiming s = {0};
    int fps, hz, allowance;
    if (scanf("%d%d%d", &fps, &hz, &allowance) != 3) return 1;
    s.reserve = streaming_whole_reserve(fps, hz, allowance);
    const uint64_t hold = streaming_fifo_hold(fps, hz, allowance);
    if (!s.reserve) return 1;
    const uint64_t extra = streaming_fifo_extra(fps, hz, allowance);
    if (buffered && (scanf("%u", &tolerance) != 1 || !tolerance)) return 1;
    for (;;) {
        uint64_t gate;
        uint32_t lost;
        int n = scanf("%" SCNu32 " %" SCNu32 " %" SCNu64 " %" SCNu64 " %" SCNu64 " %" SCNu32,
                      &s.next.seq, &s.next.rtp, &s.receive, &s.assembled, &gate, &lost);
        if (n == EOF) break;
        if (n != 6) return 1;
        // The PyroWave viewer attaches a valid RTP timestamp to each
        // decoded access unit. V1 also required loss-free pixel data.
        s.next.valid = !original || !lost;
        if (buffered) {
            uint64_t gpu, sampled;
            unsigned next_lead;
            if (scanf("%" SCNu64 " %" SCNu64 " %u", &gpu, &sampled, &next_lead) != 3) return 1;
            // The two decode slots retire on reuse, independently of swaps.
            // Do not consume a sample from shutdown or from a later decision.
            struct sample *r = &slots[current];
            const unsigned refresh = 1000000 / hz;
            if (r->gpu && r->gpu <= r->sampled && r->sampled <= gate)
                streaming_fifo_observe(&buffer, r->base, r->gpu, lead ? lead : refresh);
            uint64_t due = streaming_buffered_advance(&fifo, &buffer, &s, gate, hold, extra,
                                               refresh, tolerance);
            *r = (struct sample){fifo.cursor.deadline, gpu, sampled};
            lead = next_lead;
            current ^= 1;
            printf("%" PRIu64 "\n", due);
            continue;
        }
        printf("%" PRIu64 "\n", original ? streaming_playout_advance(&clock, &s, gate)
                                           : streaming_fifo_advance(&fifo, &s, gate, hold));
    }
    return ferror(stdin) || fflush(stdout);
}
