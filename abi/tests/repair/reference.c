/* Call the public repair provider directly to establish expected plans.
 * Exercise both GPU observation retention and transitions into and out of
 * observation-only presentation as in core-repair/test_opengl.c. */
#include "repair_provider.h"
#include <assert.h>
#include <inttypes.h>
#include <stdio.h>

static void replay(const StreamingMediaV1 *api, void *session, int transition) {
    StreamingRepairFn repair = ((const StreamingRepairMediaV1 *)api)->repair;
    uint64_t previous = 0;
    unsigned passes = 0;
    api->reset(session);
    for (unsigned i = 1; i <= (transition ? 240u : 70u); ++i) {
        uint32_t stamp = i * 1500 + (transition && i % 2 ? 180 : 0);
        uint64_t arrival = 1000000 + (uint64_t)stamp * 100 / 9;
        StreamingFrameMeta meta = {
            .tags = {i, stamp, 1, 1}, .receive_us = arrival - 2000,
            .reassembled_us = arrival, .decode_submit_us = arrival + 100
        };
        StreamingVulkanRepairScheduleV1 s = {.base = {.decoded_us = arrival + 410, .refresh_us = 8333}};
        StreamingStallPlanV1 stall = {0};
        uint64_t earliest = 0;
        StreamingAdaptiveRepairFrameV1 a = {.observe_only = transition && (i <= 80 || i > 160)};
        a.base.base.stall = transition ? &stall : NULL;
        a.base.base.wayland.adaptive = 1;
        a.base.gpu_decode_us = transition ? 0 : i == 23 ? 50000 : i >= 20 && i < 40 ? 6000 : 0;
        a.base.earliest_us = &earliest;
        StreamingRepairFrameV1 *f = &a.base.base.wayland.base;
        *f = (StreamingRepairFrameV1){
            .size = sizeof(a), .epoch = 1, .id = i, .frame = &meta,
            .schedule = &s.base, .previous_target_us = previous, .now_us = arrival + 420
        };
        uint32_t phase = 0;
        int run = repair(session, f, &phase);
        assert(run == 0 || run == 1);
        if (!transition) {
            assert(!run);
            if (i <= 12) {
                assert(!earliest && !s.base.target_us);
            } else {
                assert(earliest == meta.decode_submit_us + (i >= 23 && i <= 43 ? 6000 : 4300) + 1850);
                assert(s.base.target_us >= earliest && s.base.target_us <= meta.receive_us + 25000);
            }
        } else if (a.observe_only) {
            assert(!run && !s.base.target_us && !s.base.source_period_us && !s.fraction);
            if (i >= 12) assert(stall.wait_us);
        } else {
            passes += run;
        }
        printf("%d\t%u\t%u\t%" PRIu64 "\t%" PRIu64 "\t%" PRIu64 "\t%u\t%d\t%u\t%" PRIu64
               "\t%u\t%.9g\t%" PRIu64 "\t%u\t%.9g\n",
               transition, i, stamp, arrival, previous, a.base.gpu_decode_us, a.observe_only,
               run, phase, s.base.target_us, s.base.source_period_us, s.fraction, earliest,
               stall.wait_us, stall.fraction);
        previous = s.base.target_us ? s.base.target_us : arrival + (transition ? 14000 : 10000);
    }
    if (transition) assert(passes > 60);
}

int main(void) {
    const StreamingMediaV1 *api = streaming_get_media_v1();
    StreamingSettingV1 settings[] = {{"enabled", "true"}, {NULL, NULL}};
    StreamingRepairOpenV1 options = {
        .base = {
            .size = sizeof(options), .flags = STREAMING_VIDEO_HDR | STREAMING_REPAIR_VULKAN_FSR,
            .settings = settings, .width = 3840, .height = 2160, .fps = 60, .format = 0x80000
        },
        .interval_tolerance_us = 500
    };
    void *session = api->open(&options.base);
    assert(session);
    replay(api, session, 0);
    replay(api, session, 1);
    api->close(session);
    return 0;
}
