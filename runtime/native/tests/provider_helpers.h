// Pure public helper calls inside the test provider, before the host accepts its open.
// Do not manufacture platform handles or issue any graphics calls here.
#pragma once
#include "draw_provider.h"
#include "pacing_provider.h"
#include "plugin_api.h"
#include "provider_settings.h"
#include "support_provider.h"

static int fixture_helpers(const StreamingPacingV1 *table, Policy *policy) {
    const StreamingSettingV1 settings[] = {{"amount", "6"}, {"name", "lamp"}, {NULL, NULL}};
    const char *name = streaming_setting(settings, "name");
    if (!name || strcmp(name, "lamp") || streaming_setting(settings, "unknown") ||
        streaming_setting(NULL, "name")) return 0;

    const StreamingApiV1 api = {2, sizeof(api)};
    struct ExtendedImport { StreamingImportV1 entry; uint64_t padding; };
    const struct ExtendedImport imports[] = {
        {{sizeof(struct ExtendedImport), "a", "1.0", "tools", "2.0", NULL}, 5},
        {{sizeof(struct ExtendedImport), "b", "1.0", "tools", "2.0", &api}, 9}
    };
    if (streaming_find_api(&imports->entry, 2, "b", "tools", 2, sizeof(api)) != &api ||
        streaming_find_api(&imports->entry, 2, "b", "tools", 3, sizeof(api)) ||
        streaming_find_api(&imports->entry, 2, "b", "tools", 2, sizeof(api) + 1) ||
        streaming_find_api(&imports->entry, 2, "a", "tools", 2, sizeof(api))) return 0;

    struct ExtendedNext { StreamingSupportedV1 entry; uint64_t padding; };
    const struct ExtendedNext next[] = {
        {{.size=sizeof(struct ExtendedNext), .id="front"}, 4},
        {{.size=sizeof(struct ExtendedNext), .id="back"}, 3}
    };
    if (streaming_supported(&next->entry, 2, 1) != &next[1].entry ||
        streaming_supported(&next->entry, 2, 2) || streaming_supported(NULL, 0, 0)) return 0;

    struct ExtendedImage { StreamingImageV1 image; uint64_t padding; };
    const struct ExtendedImage images[] = {
        {{.kind=1, .name="first"}, 7}, {{.kind=1, .name="second"}, 3}
    };
    const StreamingDrawFrameV1 frame = {
        .images=images, .image_count=2, .image_size=sizeof(images[0])
    };
    if (streaming_image(&frame, 1) != &images[1].image || streaming_image(&frame, 2) ||
        streaming_find_image(&frame, 1, NULL) != &images[0].image ||
        streaming_find_image(&frame, 1, "second") != &images[1].image ||
        streaming_find_image(&frame, 2, NULL)) return 0;
    StreamingFrameMeta meta = {0};
    if (!streaming_generated(&meta)) return 0;
    meta.tags[2] = 1;
    if (streaming_generated(&meta)) return 0;

    StreamingCaptureClock clock = {0};
    if (!streaming_capture_correlate(100, 50, 110, -3, 8, 7, &clock) ||
        clock.offset_us != 52 || clock.uncertainty_us != 15 || clock.generation != 7 ||
        streaming_capture_correlate(110, 50, 100, 0, 8, 7, &clock) ||
        streaming_capture_correlate(100, 50, 201, 0, 8, 7, &clock) ||
        streaming_capture_correlate(100, 50, 110, INT64_MAX, 8, 7, &clock)) return 0;

    if (streaming_interval_error(7, 10) != 3 || streaming_interval_error(10, 7) != 3 ||
        streaming_interval_miss(0, 10, 2) || streaming_interval_miss(12, 10, 2) ||
        !streaming_interval_miss(13, 10, 2)) return 0;
    StreamingSeverity total = streaming_severity(8, 8, 1);
    const StreamingSeverity sample = streaming_severity(13, 8, 1);
    if (sample.loss_us != 6.5 || streaming_loss_fraction(sample) != 0.5 ||
        !streaming_severity_met(sample, 500000) || streaming_severity_met(sample, 500001)) return 0;
    streaming_add_severity(&total, sample);
    if (total.duration_us != 21 || total.loss_us != 6.5) return 0;
    streaming_remove_severity(&total, sample);
    if (total.duration_us != 8 || total.loss_us != 0.) return 0;

    StreamingPacingV1 copy = *table;
    if (!streaming_pacing_compatible(&copy)) return 0;
    copy.version++;
    if (streaming_pacing_compatible(&copy)) return 0;
    copy = *table;
    copy.plan = NULL;
    if (streaming_pacing_compatible(&copy)) return 0;
#define CHECK_OPTIONAL(member, check) do { \
        copy = *table; \
        copy.size = offsetof(StreamingPacingV1, member) + sizeof(copy.member); \
        if (!check(&copy) || check(NULL)) return 0; \
        --copy.size; \
        if (check(&copy)) return 0; \
        copy = *table; copy.member = NULL; \
        if (check(&copy)) return 0; \
    } while (0)
    CHECK_OPTIONAL(apply_setting, streaming_pacing_has_apply_setting);
    CHECK_OPTIONAL(detail, streaming_pacing_has_detail);
    CHECK_OPTIONAL(timed_slot, streaming_pacing_has_timed_slot);
    CHECK_OPTIONAL(intended_interval, streaming_pacing_has_intended_interval);
    CHECK_OPTIONAL(timed_ready, streaming_pacing_has_timed_ready);
    CHECK_OPTIONAL(repair_needed, streaming_pacing_has_comparison);
    CHECK_OPTIONAL(capture_stats_with_window, streaming_pacing_has_capture_window);
    CHECK_OPTIONAL(queue_horizon, streaming_pacing_has_recovery);
    CHECK_OPTIONAL(plan_with_proposal, streaming_pacing_has_proposal);
    CHECK_OPTIONAL(repaint_stats, streaming_pacing_has_repaint_stats);
#undef CHECK_OPTIONAL
    copy = *table;
    copy.gpu_service = NULL;
    if (streaming_pacing_has_recovery(&copy)) return 0;
    StreamingPacingScore score = {0};
    StreamingPolicyStats stats = {0};
    copy.size = offsetof(StreamingPacingV1, effective_plan);
    streaming_pacing_effective_plan(&copy, policy, &stats);
    if (stats.applied_us || streaming_pacing_score(&copy, policy, 57, &score)) return 0;
    streaming_pacing_effective_plan(table, policy, &stats);
    if (stats.applied_us != 34 || stats.extra_us != 19 ||
        !streaming_pacing_score(table, policy, 57, &score) || score.window_us != 57 ||
        score.eligible != 100 || score.failed != 2) return 0;
    score.history_us = 31;
    streaming_publish_score(&stats, &score, sample);
    return stats.evaluated_us == 31 && stats.quality_ppm == 500000;
}
