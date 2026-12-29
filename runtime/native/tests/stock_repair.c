// Compare every stock decision with the trusted native algorithm. The
// policy consumes only synthesized timing, never live pictures or handles.
#include "../../../modules/client/core-repair/policy.h"
#include <string.h>

typedef int (*Call)(void *, const void *, size_t, void *, size_t);
#define CHECK(test) do { if (!(test)) return __LINE__; } while (0)
enum { TARGETS, COPIES, CANDIDATES, REPAIRS, GAPS, STALLS, EARLY, OBSERVED, LARGE_CHANGE };

int exercise_stock_repair(void *channel, Call call, unsigned *counts) {
    RepairRequest hello = {.abi = REPAIR_WIRE_V1};
    RepairDecision answer = {0};
    CHECK(call(channel, &hello, sizeof(hello), &answer, sizeof(answer)) == 0);
    CHECK(answer.abi == REPAIR_WIRE_V1 && !answer.serial && !answer.flags && !answer.target);
    RepairPolicy native = {0}, comparison = {0};
    unsigned serial = 0;
    for (unsigned large = 0; large <= 1; large++) {
        uint64_t previous = 0;
        for (unsigned i = 1; i <= 144; i++) {
            uint64_t now = 2000000 + i * 1000000ULL / 120;
            uint32_t stamp = UINT32_MAX - 12000 + i * 750 + (i % 2 ? 80 : 0);
            uint32_t flags = RX_SCHEDULE;
            if (i == 1 || i == 35 || i == 95) flags |= RX_RESET;
            if (large) flags |= RX_LARGE;
            RepairRequest r = {
                .abi = REPAIR_WIRE_V1, .serial = ++serial, .flags = flags,
                .epoch = 1 + (i >= 95), .refresh = 6944, .threshold = 500,
                .id = i, .now = now + 130, .previous = previous, .decoded = now - 100,
                .frame = {.tags = {i, stamp, 1, 0}, .receive_us = now - 600,
                    .reassembled_us = now - 400, .decode_submit_us = now - 300, .lost_packets = i == 58}
            };
#ifndef _WIN32
            if (large) {
                // UHD Wayland path, with one long gap and a bypass before
                // the next epoch. Feed known completed GPU measurements.
                r.flags |= RX_ADAPTIVE | RX_ASYNC_UHD | RX_STALL | RX_EARLIEST;
                r.handoff = 200;
                r.overlap = 150;
                r.gpu_decode = 700;
                r.gpu_draw = 1100;
                r.refresh = 8333;
                r.now = now = 5000000 + i * 1000000ULL / 90;
                r.decoded = now - 100;
                r.frame.tags[1] = 1000 * i + (i >= 80 ? 1200 : 0);
                r.frame.receive_us = now - 600;
                r.frame.reassembled_us = now - 400;
                r.frame.decode_submit_us = now - 300;
                if (i >= 89 && i <= 91) r.flags |= RX_OBSERVE;
            }
#endif
            RepairDecision expected = {.abi = r.abi, .serial = serial}, got = {0};
            repair_decision(&native, &r, &expected);
            CHECK(!call(channel, &r, sizeof(r), &got, sizeof(got)));
            CHECK(!memcmp(&expected, &got, sizeof(got)));
            if (r.flags & RX_RESET) CHECK(!got.target && !(got.flags & RUN_REPAIR));
            if (r.flags & RX_OBSERVE) {
                CHECK(!got.target && !got.period && !got.phase);
                counts[OBSERVED]++;
            }
            if (got.target) CHECK(got.period && got.target >= r.now && got.target - r.now <= 25000);
            if (got.flags & RUN_REPAIR) CHECK((got.flags & COPY_ORIGINAL) && got.phase);
            if (got.earliest) CHECK(got.earliest >= r.now && got.earliest <= got.target);
            if (got.stall_ticks) CHECK(got.stall_ticks <= 740);
            counts[TARGETS] += !!got.target;
            counts[COPIES] += !!(got.flags & COPY_ORIGINAL);
            counts[CANDIDATES] += !!(got.flags & CANDIDATE);
            counts[REPAIRS] += !!(got.flags & RUN_REPAIR);
            counts[GAPS] += !!(got.flags & LONG_GAP);
            counts[STALLS] += !!got.stall_ticks;
            counts[EARLY] += !!got.earliest;
            r.flags ^= RX_LARGE;
            RepairDecision other = {.abi = r.abi, .serial = serial};
            repair_decision(&comparison, &r, &other);
            counts[LARGE_CHANGE] += memcmp(&other, &got, sizeof(got)) != 0;
            previous = got.target ? got.target : now + 1000;
        }
    }
    CHECK(counts[TARGETS] && counts[COPIES] && counts[CANDIDATES] && counts[REPAIRS]);
    CHECK(counts[LARGE_CHANGE]);
#ifndef _WIN32
    CHECK(counts[GAPS] == 1 && counts[STALLS] && counts[EARLY] && counts[OBSERVED] == 3);
#endif
    // Serial zero can only open a new session. A repeated hello cannot
    // reset cadence or carry the previous epoch into another channel.
    CHECK(call(channel, &hello, sizeof(hello), &answer, sizeof(answer)) != 0);
    return 0;
}
