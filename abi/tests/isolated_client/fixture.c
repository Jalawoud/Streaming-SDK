/* Process-local, synthetic native registrations. No graphic context or device. */
#include <stdlib.h>
/* Keep checks active in every profile and independent of the CRT assert ABI. */
#define CHECK(condition) do { if (!(condition)) abort(); } while (0)
#include "draw_provider.h"
#include "plugin_api.h"
#define streaming_bind_apis_v1 fixture_bind_apis
#define streaming_get_pacing_v1 fixture_get_pacing
#define streaming_configure_pacing_v1 fixture_configure_pacing
#include "../../../runtime/native/tests/pacing_callbacks.c"

static const StreamingApiV1 api = {2, sizeof api};
static const StreamingImportV1 imports = {sizeof imports, "local", "1.0.0", "example", "2.0.0", &api};
static const StreamingSupportedV1 next = {
    sizeof next, "core.video-draw.test", "video-draw/1", "1.0.0", NULL, NULL
};
static const StreamingFrameMeta metadata = {0};
static const StreamingImageV1 pictures[] = {
    {.kind=STREAMING_IMAGE_PICTURE, .id=19, .width=4, .height=2, .content={0,0,1,1}},
    {.kind=STREAMING_IMAGE_SOURCE, .id=21, .name="core.video-source.test", .width=2, .height=2,
     .content={0,0,1,1}},
};
static const StreamingDrawFrameV1 frame = {
    .size=sizeof frame, .id=12, .frame=&metadata, .width=4, .height=2,
    .images=pictures, .image_count=2, .image_size=sizeof(StreamingImageV1)
};
const void *fixture_resource(unsigned which, size_t *length) {
    switch (which) {
        case 0: *length = sizeof next; return &next;
        case 1: *length = sizeof imports; return &imports;
        case 2: *length = sizeof frame; return &frame;
        default: return NULL;
    }
}

static unsigned clock_reads;
static uint64_t fixture_clock_us(void) { return ++clock_reads; }

int fixture_pacing(void) {
    StreamingFrameMeta original = {.tags={1}};
    CHECK(streaming_generated(&metadata) && !streaming_generated(&original));
    const StreamingPacingV1 *p = fixture_get_pacing();
    StreamingPacingV1 short_table = *p;
    short_table.size = offsetof(StreamingPacingV1, capture_stats_with_window);
    CHECK(streaming_pacing_compatible(p) && streaming_pacing_compatible(&short_table));
    StreamingPacingV1 incompatible = short_table;
    --incompatible.size;
    CHECK(!streaming_pacing_compatible(&incompatible));
#define CHECK_TAIL(name) CHECK(streaming_pacing_has_##name(p) && !streaming_pacing_has_##name(&short_table))
    CHECK_TAIL(apply_setting);
    CHECK_TAIL(capture_window);
    CHECK_TAIL(comparison);
    CHECK_TAIL(detail);
    CHECK_TAIL(intended_interval);
    CHECK_TAIL(proposal);
    CHECK_TAIL(recovery);
    CHECK_TAIL(repaint_stats);
    CHECK_TAIL(timed_ready);
    CHECK_TAIL(timed_slot);
#undef CHECK_TAIL
    const StreamingSettingV1 settings[] = {{"graph_line_width","2"},{NULL,NULL}};
    const int32_t options[] = {6,0,0,0,0,1};
    const StreamingCoreV1 core = {1, sizeof core, fixture_clock_us};
    const int flags = STREAMING_FIXED_PACING | STREAMING_FIXED_ONE_PENDING |
        STREAMING_ACCEPTS_DXGI_PRESENT_WINDOW | STREAMING_ACCEPTS_CAPTURE_BOUNDS |
        STREAMING_FIXED_BUFFER_TIME;
    CHECK(flags == 61 && fixture_bind_apis("video-pacing/1", &core, NULL, 0) == 0);
    CHECK(fixture_configure_pacing(settings) == 0);
    Policy *policy = p->open(60,120,1,1,0,flags,options);
    CHECK(policy && clock_reads >= 2);
    StreamingPolicyStats plan = {0};
    StreamingPacingScore measured = {0};
    streaming_pacing_effective_plan(&short_table, policy, &plan);
    CHECK(!plan.applied_us && !streaming_pacing_score(&short_table, policy, 10, &measured));
    streaming_pacing_effective_plan(p, policy, &plan);
    CHECK(plan.applied_us == 34 && plan.extra_us == 19);
    CHECK(streaming_pacing_score(p, policy, 112, &measured));
    CHECK(measured.eligible == 100 && measured.failed == 2 && measured.window_us == 112);
    p->close(policy);
    return (int)(measured.eligible - measured.failed);
}
