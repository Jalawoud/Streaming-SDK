/* Exercise the public ABI as an external C host. Keep checks active in release builds. */
#include "streaming_portable.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(test) do { \
    if (!(test)) { \
        fprintf(stderr, "%s:%d: check failed: %s\n", __FILE__, __LINE__, #test); \
        exit(EXIT_FAILURE); \
    } \
} while (0)

#define EXPECT(call, expected) do { \
    vs_status actual_status = (call); \
    if (actual_status != (expected)) { \
        fprintf(stderr, "%s:%d: expected %s from %s, got %s (%d)\n", \
                __FILE__, __LINE__, #expected, #call, vs_status_message(actual_status), \
                (int)actual_status); \
        exit(EXIT_FAILURE); \
    } \
} while (0)

static const vs_stream stream = {
    .session_id = UINT64_C(0x8000000000000001),
    .generation = UINT64_MAX,
    .bitrate_bps = UINT64_C(5000000000),
    .app_id = UINT32_MAX, .width = 3840, .height = 2160, .fps = 120,
    .codec = VS_HEVC, .bit_depth = 10, .chroma = 444, .audio_duration_ms = 5,
    .flags = VS_RESUMING | VS_HDR_REQUESTED | VS_AUDIO | VS_CONTROLLER | VS_HAPTICS_PCM
};
static const vs_request phase_query = {"example.session", "phase", 1, NULL, 0};

static uint8_t read_phase(vs_host *host) {
    vs_outcome outcome;
    uint8_t response[2] = {255, 255};
    size_t written = SIZE_MAX;
    EXPECT(vs_invoke(host, &phase_query, response, 1, &written, &outcome), VS_OK);
    CHECK(outcome.action == VS_FULFILLED && written == 1 && response[1] == 255);
    return response[0];
}

static void dynamic_plugin(const char *path) {
    vs_host *first = NULL;
    vs_host *second = NULL;
    vs_outcome outcome;
    vs_plan plan;
    EXPECT(vs_open(NULL, &first), VS_INVALID);
    EXPECT(vs_open(path, NULL), VS_INVALID);
    EXPECT(vs_open("relative-plugin", &first), VS_INVALID);
    CHECK(first == NULL);
    EXPECT(vs_open(path, &first), VS_OK);
    EXPECT(vs_open(path, &second), VS_OK);
    CHECK(first && second && first != second);
    const uint32_t required = VS_CAP_PREPARE | VS_CAP_EVENT | VS_CAP_INVOKE;
    CHECK((vs_capabilities(first) & required) == required);
    CHECK(read_phase(first) == 0 && read_phase(second) == 0);

    memset(&plan, 0xff, sizeof(plan));
    memset(&outcome, 0xff, sizeof(outcome));
    EXPECT(vs_prepare(first, NULL, &stream, &plan, &outcome), VS_OK);
    CHECK(outcome.action == VS_FULFILLED && !outcome.has_audit_id);
    CHECK(plan.fields == (VS_STICK_DEADZONE | VS_INVERT_RIGHT_Y | VS_RUMBLE_PERCENT));
    CHECK(plan.stick_deadzone == 4096 && plan.invert_right_y == 1 && plan.rumble_percent == 50);

    for (uint32_t phase = VS_PREPARING; phase <= VS_APP_RETIRING; ++phase) {
        EXPECT(vs_event(first, NULL, &stream, phase, &outcome), VS_OK);
        CHECK(outcome.action == VS_FULFILLED && read_phase(first) == phase);
    }
    EXPECT(vs_event(first, NULL, &stream, 0, &outcome), VS_INVALID);
    EXPECT(vs_event(first, NULL, &stream, VS_APP_RETIRING + 1, &outcome), VS_INVALID);
    vs_stream invalid = stream;
    invalid.flags |= UINT32_C(0x80000000);
    EXPECT(vs_event(first, NULL, &invalid, VS_ENDED, &outcome), VS_INVALID);
    invalid = stream;
    invalid.codec = 0;
    EXPECT(vs_event(first, NULL, &invalid, VS_ENDED, &outcome), VS_INVALID);
    invalid = stream;
    invalid.bit_depth = 9;
    EXPECT(vs_event(first, NULL, &invalid, VS_ENDED, &outcome), VS_INVALID);
    invalid = stream;
    invalid.chroma = 422;
    EXPECT(vs_event(first, NULL, &invalid, VS_ENDED, &outcome), VS_INVALID);
    CHECK(read_phase(first) == VS_APP_RETIRING && read_phase(second) == 0);

    size_t written = SIZE_MAX;
    uint8_t reply;
    vs_request query = phase_query;
    query.major = 2;
    EXPECT(vs_invoke(first, &query, &reply, 1, &written, &outcome), VS_UNSUPPORTED);
    CHECK(written == 0 && outcome.action == VS_FAILURE && outcome.reason[0] && outcome.effect[0]);
    query = phase_query;
    query.interface_id = "other";
    EXPECT(vs_invoke(first, &query, &reply, 1, &written, &outcome), VS_UNSUPPORTED);
    query = phase_query;
    query.operation = "reset";
    EXPECT(vs_invoke(first, &query, &reply, 1, &written, &outcome), VS_UNSUPPORTED);
    EXPECT(vs_invoke(first, &phase_query, NULL, 0, &written, &outcome), VS_LIMIT);
    CHECK(outcome.action == VS_FAILURE && written == 0);
    query = phase_query;
    query.size = 1;
    query.data = (const uint8_t *)"x";
    EXPECT(vs_invoke(first, &query, &reply, 1, &written, &outcome), VS_INVALID);
    CHECK(read_phase(first) == VS_APP_RETIRING);

    EXPECT(vs_close(first, &outcome), VS_OK);
    CHECK(outcome.action == VS_FULFILLED);
    EXPECT(vs_event(second, NULL, &stream, VS_PAUSED, &outcome), VS_OK);
    EXPECT(vs_open(path, &first), VS_OK);
    CHECK(read_phase(first) == 0 && read_phase(second) == VS_PAUSED);
    EXPECT(vs_close(first, &outcome), VS_OK);
    EXPECT(vs_close(second, NULL), VS_OK);
}

typedef struct {
    vs_status status;
    vs_plan plan;
    vs_outcome outcome;
    unsigned calls;
    unsigned releases;
} fixture;

static vs_status prepare(void *context, const vs_services *services, const vs_stream *input,
                         vs_plan *plan, vs_outcome *outcome) {
    fixture *state = context;
    CHECK(!services && !plan->fields && outcome->action == VS_PENDING);
    CHECK(input->session_id == stream.session_id && input->generation == stream.generation);
    CHECK(input->bitrate_bps == stream.bitrate_bps && input->app_id == stream.app_id);
    CHECK(input->width == 3840 && input->height == 2160 && input->fps == 120);
    CHECK(input->codec == VS_HEVC && input->bit_depth == 10 && input->chroma == 444);
    CHECK(input->audio_duration_ms == 5 && input->flags == stream.flags);
    ++state->calls;
    *plan = state->plan;
    *outcome = state->outcome;
    return state->status;
}

static vs_status cleanup(void *context, vs_outcome *outcome) {
    fixture *state = context;
    ++state->releases;
    *outcome = (vs_outcome){
        .action = VS_FAILURE, .reason = "The optional final report was dropped",
        .effect = "The host can retire this instance without the report"
    };
    return VS_FAILED;
}

/* Mirror src/outcome/contract.rs through the C adapter, including a changed
 * outcome with no diagnostic sink. Only the invocation's reply can settle it. */
static void outcomes(void) {
    fixture state = {0};
    vs_plugin plugin = {
        .abi_version = VS_ABI_VERSION, .struct_size = sizeof(plugin), .context = &state,
        .prepare = prepare, .destroy = cleanup
    };
    vs_host *host = NULL;
    vs_plan result;
    vs_outcome outcome;
    EXPECT(vs_attach(NULL, &host), VS_INVALID);
    EXPECT(vs_attach(&plugin, NULL), VS_INVALID);
    ++plugin.abi_version;
    EXPECT(vs_attach(&plugin, &host), VS_INCOMPATIBLE);
    --plugin.abi_version;
    --plugin.struct_size;
    EXPECT(vs_attach(&plugin, &host), VS_INCOMPATIBLE);
    CHECK(!host && !state.releases);
    ++plugin.struct_size;
    EXPECT(vs_attach(&plugin, &host), VS_OK);
    plugin.prepare = NULL; /* Table was copied. */
    EXPECT(vs_prepare(NULL, NULL, &stream, &result, &outcome), VS_INVALID);
    EXPECT(vs_prepare(host, NULL, NULL, &result, &outcome), VS_INVALID);
    EXPECT(vs_prepare(host, NULL, &stream, NULL, &outcome), VS_INVALID);
    EXPECT(vs_prepare(host, NULL, &stream, &result, NULL), VS_INVALID);
    EXPECT(vs_event(host, NULL, &stream, VS_PREPARING, &outcome), VS_UNSUPPORTED);
    CHECK(outcome.action == VS_FAILURE && !state.calls);

    const vs_plan full = {
        .fields = VS_PREFER_ENCODER | VS_RUMBLE_PERCENT | VS_HAPTICS_PERCENT |
                  VS_STICK_DEADZONE | VS_INVERT_LEFT_Y | VS_INVERT_RIGHT_Y,
        .rumble_percent = 100, .haptics_percent = 0, .stick_deadzone = 32767,
        .invert_left_y = 1, .invert_right_y = 0, .prefer_encoder = "example.host/backend"
    };
    state.plan = full;
    state.outcome.action = VS_FULFILLED;
    EXPECT(vs_prepare(host, NULL, &stream, &result, &outcome), VS_OK);
    CHECK(state.calls == 1 && result.fields == full.fields && result.rumble_percent == 100);
    CHECK(result.haptics_percent == 0 && result.stick_deadzone == 32767);
    CHECK(result.invert_left_y == 1 && !result.invert_right_y);
    CHECK(strcmp(result.prefer_encoder, full.prefer_encoder) == 0);
    state.plan = (vs_plan){0};
    const vs_services empty_services = {0};
    EXPECT(vs_prepare(host, &empty_services, &stream, &result, &outcome), VS_OK);
    CHECK(!result.fields && outcome.action == VS_FULFILLED);

    state.outcome = (vs_outcome){
        .action = VS_FALLBACK, .has_audit_id = 1, .audit_id = UINT64_MAX,
        .reason = "The controller preference was unavailable",
        .effect = "The host keeps the default controller settings"
    };
    EXPECT(vs_prepare(host, NULL, &stream, &result, &outcome), VS_OK);
    CHECK(outcome.action == VS_FALLBACK && outcome.has_audit_id && outcome.audit_id == UINT64_MAX);
    CHECK(!result.fields && strcmp(outcome.reason, state.outcome.reason) == 0);
    CHECK(strcmp(outcome.effect, state.outcome.effect) == 0);
    state.outcome.action = VS_DEGRADED;
    EXPECT(vs_prepare(host, NULL, &stream, &result, &outcome), VS_OK);
    CHECK(outcome.action == VS_DEGRADED);
    state.outcome.action = VS_FAILURE;
    state.status = VS_DENIED;
    state.plan = full; /* No recommendation from a failed operation may escape. */
    EXPECT(vs_prepare(host, NULL, &stream, &result, &outcome), VS_DENIED);
    CHECK(!result.fields && outcome.action == VS_FAILURE && outcome.audit_id == UINT64_MAX);

    state.status = VS_OK;
    const vs_outcome invalid[] = {
        {.action = VS_PENDING},
        {.action = VS_FALLBACK, .reason = "No controller"},
        {.action = VS_FALLBACK, .effect = "Retaining host settings"},
        {.action = VS_DEGRADED, .reason = "   ", .effect = "Retaining host settings"},
        {.action = VS_DEGRADED, .reason = "No\ncontroller", .effect = "Retaining host settings"},
        {.action = VS_DEGRADED, .reason = "\xff", .effect = "Retaining host settings"},
        {.action = VS_FAILURE, .reason = "No controller", .effect = "Retaining host settings"},
        {.action = VS_FULFILLED, .reason = "Unexpected reason"},
        {.action = VS_FULFILLED, .has_audit_id = 1, .audit_id = 13},
        {.action = VS_DEGRADED, .has_audit_id = 2, .reason = "No controller",
         .effect = "Retaining host settings"},
        {.action = UINT32_MAX}
    };
    for (size_t i = 0; i < sizeof(invalid) / sizeof(*invalid); ++i) {
        state.outcome = invalid[i];
        EXPECT(vs_prepare(host, NULL, &stream, &result, &outcome), VS_CONTRACT);
        CHECK(!result.fields && outcome.action == VS_FAILURE && outcome.reason[0] && outcome.effect[0]);
    }
    state.outcome = (vs_outcome){.action = VS_DEGRADED, .effect = "Retaining host settings"};
    memset(state.outcome.reason, 'x', sizeof(state.outcome.reason));
    EXPECT(vs_prepare(host, NULL, &stream, &result, &outcome), VS_CONTRACT);
    state.outcome = (vs_outcome){.action = VS_FULFILLED};
    const vs_plan bad_plans[] = {
        {.fields = UINT32_MAX},
        {.fields = VS_RUMBLE_PERCENT, .rumble_percent = 101},
        {.fields = VS_HAPTICS_PERCENT, .haptics_percent = 101},
        {.fields = VS_STICK_DEADZONE, .stick_deadzone = 32768},
        {.fields = VS_INVERT_LEFT_Y, .invert_left_y = 2},
        {.fields = VS_INVERT_RIGHT_Y, .invert_right_y = UINT32_MAX},
        {.fields = VS_PREFER_ENCODER, .prefer_encoder = "a//b"},
        {.fields = VS_PREFER_ENCODER, .prefer_encoder = "a/b/c"},
        {.fields = VS_PREFER_ENCODER, .prefer_encoder = ""}
    };
    for (size_t i = 0; i < sizeof(bad_plans) / sizeof(*bad_plans); ++i) {
        state.plan = bad_plans[i];
        EXPECT(vs_prepare(host, NULL, &stream, &result, &outcome), VS_CONTRACT);
        CHECK(!result.fields);
    }
    memset(state.plan.prefer_encoder, 'x', sizeof(state.plan.prefer_encoder));
    EXPECT(vs_prepare(host, NULL, &stream, &result, &outcome), VS_CONTRACT);
    state.plan.prefer_encoder[128] = '/';
    state.plan.prefer_encoder[257] = '\0';
    EXPECT(vs_prepare(host, NULL, &stream, &result, &outcome), VS_OK);
    CHECK(outcome.action == VS_FULFILLED && strlen(result.prefer_encoder) == 257);
    EXPECT(vs_close(host, &outcome), VS_FAILED);
    CHECK(state.releases == 1 && outcome.action == VS_FAILURE);
    /* A dropped cleanup diagnostic cannot prevent a new instance. */
    plugin.prepare = prepare;
    EXPECT(vs_attach(&plugin, &host), VS_OK);
    EXPECT(vs_prepare(host, NULL, &stream, &result, &outcome), VS_OK);
    EXPECT(vs_close(host, NULL), VS_FAILED);
    CHECK(state.releases == 2);
}

typedef struct {
    vs_host *host;
    const vs_services *current;
    unsigned calls;
    vs_request request;
    int overflow;
    int missing_count;
    int unknown_status;
    int forbidden;
} service_state;

/* This method is used both as a plugin service and as a scoped host service. */
static vs_status reverse(void *context, const vs_request *request, uint8_t *output,
                         size_t capacity, size_t *written, vs_outcome *outcome) {
    service_state *state = context;
    ++state->calls;
    CHECK(outcome->action == VS_PENDING);
    if (state->current) {
        /* A scoped host service must reject recursive dispatch too. */
        const vs_services *current = state->current;
        state->current = NULL;
        uint8_t nested_reply[3];
        size_t nested_written = SIZE_MAX;
        vs_outcome nested_outcome;
        EXPECT(current->invoke(current->context, request, nested_reply, 3,
                               &nested_written, &nested_outcome), VS_BUSY);
        CHECK(!nested_written && nested_outcome.action == VS_FAILURE);
    }
    if (state->forbidden || request->major != 1 ||
        strcmp(request->interface_id, "example.bytes") || strcmp(request->operation, "reverse")) {
        *outcome = (vs_outcome){
            .action = VS_FAILURE, .reason = "The host did not grant this method",
            .effect = "The data was left unchanged", .has_audit_id = 1, .audit_id = 7
        };
        return VS_DENIED;
    }
    CHECK(capacity >= request->size);
    for (size_t i = 0; i < request->size; ++i) {
        output[i] = request->data[request->size - 1 - i];
    }
    if (!state->missing_count) {
        *written = state->overflow ? capacity + 1 : request->size;
    }
    outcome->action = VS_FULFILLED;
    return state->unknown_status ? -123 : VS_OK;
}

static vs_status on_event(void *context, const vs_services *services, const vs_stream *input,
                          uint32_t phase, vs_outcome *outcome) {
    service_state *state = context;
    CHECK(services && services->invoke && phase == VS_CONNECTED);
    CHECK(input->session_id == stream.session_id);
    /* A reentrant call cannot access the active instance. */
    vs_outcome nested_outcome;
    uint8_t nested_reply;
    size_t nested_written = SIZE_MAX;
    EXPECT(vs_invoke(state->host, &phase_query, &nested_reply, 1, &nested_written, &nested_outcome),
           VS_BUSY);
    CHECK(!nested_written && nested_outcome.action == VS_FAILURE);
    uint8_t reply[3];
    size_t written = SIZE_MAX;
    state->current = services;
    vs_status status = services->invoke(services->context, &state->request, reply, sizeof(reply),
                                        &written, outcome);
    state->current = NULL;
    if (status == VS_OK) {
        CHECK(written == 3 && reply[0] == 123 && reply[1] == 0 && reply[2] == 255);
    } else {
        CHECK(!written && outcome->action == VS_FAILURE);
    }
    return status;
}

static void services(void) {
    static const uint8_t data[] = {255, 0, 123};
    const vs_request request = {"example.bytes", "reverse", 1, data, sizeof(data)};
    service_state state = {.request = request};
    vs_plugin plugin = {
        .abi_version = VS_ABI_VERSION, .struct_size = sizeof(plugin), .context = &state
    };
    vs_outcome outcome;
    EXPECT(vs_attach(&plugin, &state.host), VS_INVALID);
    plugin.invoke = reverse;
    plugin.event = on_event;
    EXPECT(vs_attach(&plugin, &state.host), VS_OK);
    CHECK(vs_capabilities(state.host) == (VS_CAP_EVENT | VS_CAP_INVOKE));

    char long_name[130];
    memset(long_name, 'x', sizeof(long_name) - 1);
    long_name[sizeof(long_name) - 1] = '\0';
    const vs_request malformed[] = {
        {NULL, "valid", 1, NULL, 0},
        {"valid", NULL, 1, NULL, 0},
        {"", "valid", 1, NULL, 0},
        {"valid", long_name, 1, NULL, 0},
        {"valid", "not valid", 1, NULL, 0},
        {"bad/name", "valid", 1, NULL, 0},
        {"valid", "valid", 0, NULL, 0},
        {"valid", "valid", 1, NULL, 1}
    };
    size_t written = SIZE_MAX;
    uint8_t reply[3];
    for (size_t i = 0; i < sizeof(malformed) / sizeof(*malformed); ++i) {
        EXPECT(vs_invoke(state.host, &malformed[i], reply, 3, &written, &outcome), VS_INVALID);
    }
    EXPECT(vs_invoke(state.host, &request, NULL, 3, &written, &outcome), VS_INVALID);
    EXPECT(vs_invoke(state.host, &request, reply, 3, NULL, &outcome), VS_INVALID);
    EXPECT(vs_invoke(state.host, &request, reply, 3, &written, NULL), VS_INVALID);
    static uint8_t large_data[VS_MAX_BYTES + 1], large_reply[VS_MAX_BYTES + 1];
    vs_request large = request;
    large.data = large_data;
    large.size = sizeof(large_data);
    EXPECT(vs_invoke(state.host, &large, reply, 3, &written, &outcome), VS_LIMIT);
    EXPECT(vs_invoke(state.host, &request, large_reply, sizeof(large_reply), &written, &outcome), VS_LIMIT);
    CHECK(!state.calls);

    large.size = VS_MAX_BYTES;
    large_data[0] = 65;
    EXPECT(vs_invoke(state.host, &large, large_reply, VS_MAX_BYTES, &written, &outcome), VS_OK);
    CHECK(written == VS_MAX_BYTES && large_reply[written - 1] == 65);
    vs_request empty = request;
    empty.size = 0;
    empty.data = NULL;
    EXPECT(vs_invoke(state.host, &empty, NULL, 0, &written, &outcome), VS_OK);
    CHECK(written == 0 && outcome.action == VS_FULFILLED);
    state.overflow = 1;
    EXPECT(vs_invoke(state.host, &request, reply, 3, &written, &outcome), VS_CONTRACT);
    CHECK(!written && outcome.action == VS_FAILURE);
    state.overflow = 0;
    state.missing_count = 1;
    EXPECT(vs_invoke(state.host, &empty, NULL, 0, &written, &outcome), VS_CONTRACT);
    CHECK(!written && outcome.action == VS_FAILURE);
    state.missing_count = 0;
    state.unknown_status = 1;
    EXPECT(vs_invoke(state.host, &request, reply, 3, &written, &outcome), VS_CONTRACT);
    state.unknown_status = 0;
    EXPECT(vs_invoke(state.host, &request, reply, 3, &written, &outcome), VS_OK);
    CHECK(written == 3 && reply[0] == 123 && reply[1] == 0 && reply[2] == 255);

    /* A plugin calling back into the host gets the same validation and
     * outcome guarantees, including grant withdrawal between events. */
    state.calls = 0;
    const vs_services scoped = {&state, reverse};
    state.request = malformed[4];
    EXPECT(vs_event(state.host, &scoped, &stream, VS_CONNECTED, &outcome), VS_INVALID);
    CHECK(!state.calls);
    state.request = request;
    state.overflow = 1;
    EXPECT(vs_event(state.host, &scoped, &stream, VS_CONNECTED, &outcome), VS_CONTRACT);
    state.overflow = 0;
    EXPECT(vs_event(state.host, &scoped, &stream, VS_CONNECTED, &outcome), VS_OK);
    state.forbidden = 1;
    EXPECT(vs_event(state.host, &scoped, &stream, VS_CONNECTED, &outcome), VS_DENIED);
    CHECK(outcome.action == VS_FAILURE && outcome.has_audit_id && outcome.audit_id == 7);
    state.forbidden = 0;
    EXPECT(vs_event(state.host, &scoped, &stream, VS_CONNECTED, &outcome), VS_OK);
    CHECK(state.calls == 4 && outcome.action == VS_FULFILLED && !outcome.has_audit_id);
    EXPECT(vs_close(state.host, &outcome), VS_OK);
    CHECK(outcome.action == VS_FULFILLED);
}

typedef struct {
    const vs_media *expected;
    unsigned calls;
    uint32_t action;
} observer;

static vs_status observe(void *context, const vs_stream *input, const vs_media *media,
                         vs_outcome *outcome) {
    observer *state = context;
    const vs_media *expected = state->expected;
    ++state->calls;
    CHECK(expected && outcome->action == VS_PENDING && input->generation == stream.generation);
    CHECK(media->kind == expected->kind && media->storage == expected->storage);
    CHECK(media->sequence == expected->sequence && media->timestamp_ns == expected->timestamp_ns);
    CHECK(media->width == expected->width && media->height == expected->height);
    CHECK(media->format == expected->format && media->flags == expected->flags);
    CHECK(media->modifier == expected->modifier && media->plane_count == expected->plane_count);
    for (size_t i = 0; i < media->plane_count; ++i) {
        const vs_plane *a = &media->planes[i], *b = &expected->planes[i];
        CHECK(a->data == b->data && a->size == b->size && a->stride == b->stride);
        CHECK(a->handle == b->handle && a->offset == b->offset);
        CHECK(a->acquire_fence == b->acquire_fence);
        if (media->storage == VS_CPU) {
            CHECK(a->size && a->data[0] == 42 && a->data[a->size - 1] == 42);
        }
    }
    outcome->action = state->action;
    return VS_OK;
}

static void observed(vs_host *host, observer *state, const vs_media *media) {
    vs_outcome outcome;
    unsigned before = state->calls;
    vs_media expected = *media;
    vs_plane original[VS_MAX_PLANES];
    CHECK(media->plane_count <= VS_MAX_PLANES);
    memcpy(original, media->planes, media->plane_count * sizeof(*original));
    expected.planes = original;
    state->expected = &expected;
    EXPECT(vs_observe(host, &stream, media, &outcome), VS_OK);
    state->expected = NULL;
    CHECK(outcome.action == VS_FULFILLED && state->calls == before + 1);
}

static void media_observation(void) {
    vs_host *host = NULL;
    vs_outcome outcome;
    uint8_t pixels[64];
    memset(pixels, 42, sizeof(pixels));
    vs_plane planes[VS_MAX_PLANES + 1] = {{.data = pixels, .size = 8}};
    vs_media media = {
        .kind = VS_CODED_VIDEO, .storage = VS_CPU, .format = VS_HEVC,
        .sequence = UINT64_MAX, .timestamp_ns = UINT64_C(0x8000000000000010),
        .flags = VS_KEYFRAME | VS_AFTER_INVALIDATION, .planes = planes, .plane_count = 1
    };

    /* A v1 prefix may omit the entire optional observer slot. A partial
     * pointer must be rejected. Ignore any bytes outside the declared table. */
    const uint32_t prefix = (uint32_t)offsetof(vs_plugin, observe);
    vs_plugin plugin = {
        .abi_version = VS_ABI_VERSION, .struct_size = prefix + 1,
        .prepare = prepare, .observe = observe
    };
    EXPECT(vs_attach(&plugin, &host), VS_INCOMPATIBLE);
    CHECK(!host && !vs_capabilities(NULL));
    plugin.struct_size = prefix;
    EXPECT(vs_attach(&plugin, &host), VS_OK);
    CHECK(vs_capabilities(host) == VS_CAP_PREPARE);
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_UNSUPPORTED);
    CHECK(outcome.action == VS_FAILURE);
    EXPECT(vs_close(host, &outcome), VS_OK);

    observer state = {.action = VS_FULFILLED};
    plugin.struct_size = sizeof(plugin);
    plugin.context = &state;
    plugin.prepare = NULL;
    EXPECT(vs_attach(&plugin, &host), VS_OK);
    CHECK(vs_capabilities(host) == VS_CAP_OBSERVE);
    EXPECT(vs_observe(host, &stream, NULL, &outcome), VS_INVALID);
    EXPECT(vs_observe(host, NULL, &media, &outcome), VS_INVALID);
    EXPECT(vs_observe(host, &stream, &media, NULL), VS_INVALID);
    observed(host, &state, &media);
    media.flags = UINT32_MAX;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    media.kind = VS_OPUS;
    media.flags = 0;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    media.format = 0;
    observed(host, &state, &media);
    media.planes = NULL;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    media.planes = planes;
    media.plane_count = 0;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    media.plane_count = VS_MAX_PLANES + 1;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    media.plane_count = 1;
    planes[0].size = 0;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);

    /* 4 x 2 raw frames. Each plane has an independent address. Validate
     * both its row width and the byte extent through its last row. */
    media.kind = VS_RAW_VIDEO;
    media.width = 4;
    media.height = 2;
    const struct {
        uint32_t format, stride, chroma_stride, chroma_height;
        size_t count;
    } layouts[] = {
        {VS_RGBA8, 16, 0, 0, 1}, {VS_BGRA8, 16, 0, 0, 1},
        {VS_RGB10A2, 16, 0, 0, 1}, {VS_BGR10A2, 16, 0, 0, 1},
        {VS_RGBA16_FLOAT, 32, 0, 0, 1}, {VS_NV12, 4, 4, 1, 2},
        {VS_P010, 8, 8, 1, 2}, {VS_I420, 4, 2, 1, 3}, {VS_I444, 4, 4, 2, 3},
        {VS_I420P10, 8, 4, 1, 3}, {VS_I444P10, 8, 8, 2, 3}
    };
    uint8_t chroma[2][16];
    memset(chroma, 42, sizeof(chroma));
    for (size_t i = 0; i < sizeof(layouts) / sizeof(*layouts); ++i) {
        media.format = layouts[i].format;
        media.plane_count = layouts[i].count;
        planes[0].stride = layouts[i].stride;
        planes[0].size = planes[0].stride * media.height;
        for (size_t p = 1; p < media.plane_count; ++p) {
            planes[p].data = chroma[p - 1];
            planes[p].stride = layouts[i].chroma_stride;
            planes[p].size = planes[p].stride * layouts[i].chroma_height;
        }
        observed(host, &state, &media);
        --planes[media.plane_count - 1].size;
        EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
        ++planes[media.plane_count - 1].size;
        --planes[0].stride;
        EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    }
    /* Odd dimensions round up the 4:2:0 chroma extents. */
    media.format = VS_NV12;
    media.width = media.height = 3;
    media.plane_count = 2;
    planes[0].stride = 3;
    planes[0].size = 9;
    planes[1].stride = 4;
    planes[1].size = 8;
    observed(host, &state, &media);
    --planes[1].size;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);

    /* Final-row padding is optional. Unrepresentable widths must not wrap. */
    media.format = VS_RGBA8;
    media.width = 4;
    media.height = 2;
    media.plane_count = 1;
    planes[0].stride = 24;
    planes[0].size = 40;
    observed(host, &state, &media);
    --planes[0].size;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    ++planes[0].size;
    media.width = UINT32_C(0x40000004);
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    media.width = 4;
    planes[0].handle = 1;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    planes[0].handle = 0;
    planes[0].data = NULL;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);

    /* These are opaque metadata fixtures. No OS resources are acquired. */
    media.storage = VS_DMABUF;
    media.format = UINT32_C(0x3231564e); /* DRM_FORMAT_NV12 */
    media.modifier = UINT64_C(0x0100000000000002);
    media.plane_count = 2;
    planes[0] = (vs_plane){.handle = 8, .offset = 128, .stride = 8, .acquire_fence = 17};
    planes[1] = (vs_plane){.handle = 9, .offset = 256, .stride = 8, .acquire_fence = -1};
    observed(host, &state, &media);
    planes[1].acquire_fence = -2;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    planes[1].acquire_fence = -1;
    planes[0].handle = UINT64_MAX;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    planes[0].handle = 0; /* fd zero is a valid descriptor number. */
    observed(host, &state, &media);
    planes[0].offset = UINT64_MAX;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);

    media.format = VS_BGRA8;
    media.modifier = 0;
    media.plane_count = 1;
    for (uint32_t storage = VS_D3D11; storage <= VS_AHARDWAREBUFFER; ++storage) {
        media.storage = storage;
        planes[0] = (vs_plane){
            .handle = (uint64_t)(uintptr_t)pixels, .offset = storage == VS_D3D11 ? 3u : 0u
        };
        observed(host, &state, &media);
        planes[0].offset = storage == VS_D3D11 ? UINT64_MAX : 1;
        EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
        planes[0].offset = 0;
        planes[0].handle = 0;
        EXPECT(vs_observe(host, &stream, &media, &outcome), VS_INVALID);
    }
    planes[0].handle = (uint64_t)(uintptr_t)pixels;
    state.expected = &media;
    state.action = VS_PENDING;
    EXPECT(vs_observe(host, &stream, &media, &outcome), VS_CONTRACT);
    CHECK(outcome.action == VS_FAILURE);
    state.action = VS_FULFILLED;
    observed(host, &state, &media);
    EXPECT(vs_close(host, &outcome), VS_OK);
}

static unsigned rollbacks;

static vs_status broken_cleanup(void *context, vs_outcome *outcome) {
    CHECK(context == &rollbacks);
    ++rollbacks;
    *outcome = (vs_outcome){.action = VS_FAILURE, .has_audit_id = 1, .audit_id = 0,
        .reason = "invalid\ntext", .effect = "Instance destroyed"};
    return VS_FAILED;
}

static vs_status bad_size(uint32_t abi, size_t capacity, vs_plugin *plugin) {
    CHECK(abi == VS_ABI_VERSION && capacity == sizeof(*plugin));
    *plugin = (vs_plugin){.abi_version = abi, .struct_size = sizeof(*plugin) + 1,
        .context = &rollbacks, .prepare = prepare, .destroy = broken_cleanup};
    return VS_OK;
}

static vs_status factory_failed(uint32_t abi, size_t capacity, vs_plugin *plugin) {
    bad_size(abi, capacity, plugin);
    return VS_DENIED; /* No ownership transfer. The table must be ignored. */
}

static void factories(void) {
    vs_outcome rollback = {.action = VS_FAILURE};
    vs_host *host = NULL;
    EXPECT(vs_create(NULL, &host, &rollback), VS_INVALID);
    CHECK(!host && rollback.action == VS_PENDING);
    EXPECT(vs_create(bad_size, NULL, &rollback), VS_INVALID);
    CHECK(!rollbacks);
    EXPECT(vs_create(bad_size, &host, &rollback), VS_INCOMPATIBLE);
    CHECK(!host && rollbacks == 1 && rollback.action == VS_FAILURE);
    CHECK(rollback.has_audit_id && !rollback.audit_id);
    CHECK(!strcmp(rollback.reason, vs_status_message(VS_CONTRACT)));
    EXPECT(vs_create(factory_failed, &host, &rollback), VS_DENIED);
    CHECK(!host && rollbacks == 1 && rollback.action == VS_PENDING && !rollback.has_audit_id);
    EXPECT(vs_create(bad_size, &host, NULL), VS_INCOMPATIBLE);
    CHECK(!host && rollbacks == 2);

    /* A caller of vs_attach can actually supply a larger static table. */
    struct { vs_plugin v1; uint64_t tail; } extended = {0};
    extended.v1 = (vs_plugin){.abi_version = VS_ABI_VERSION,
        .struct_size = sizeof(extended), .prepare = prepare};
    EXPECT(vs_attach(&extended.v1, &host), VS_OK);
    CHECK(vs_capabilities(host) == VS_CAP_PREPARE);
    EXPECT(vs_close(host, NULL), VS_OK);
}

int main(int argc, char **argv) {
    CHECK(argc == 2 || argc == 3);
    CHECK(vs_abi_version() == VS_ABI_VERSION);
    for (int status = VS_OK; status <= VS_DENIED; ++status) {
        CHECK(vs_status_message(status) && vs_status_message(status)[0]);
    }
    dynamic_plugin(argv[1]);
    factories();
    if (argc == 3) {
        vs_host *host = NULL;
        vs_outcome rollback;
        EXPECT(vs_open_with_rollback(argv[2], &host, &rollback), VS_INCOMPATIBLE);
        CHECK(!host && rollback.action == VS_FAILURE && rollback.has_audit_id);
        CHECK(rollback.audit_id == 8702);
        EXPECT(vs_open_with_rollback(argv[1], &host, &rollback), VS_OK);
        CHECK(host && rollback.action == VS_PENDING && !rollback.has_audit_id);
        EXPECT(vs_close(host, NULL), VS_OK);
    }
    outcomes();
    services();
    media_observation();
    puts("C ABI session, outcome, service and media checks passed");
    return EXIT_SUCCESS;
}
