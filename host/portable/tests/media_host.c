/* Standalone host for media_plugin.c. This example opts in only for two
 * synthetic frames and keeps ownership of all pixels throughout each call. */
#include "streaming_portable.h"

#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define CHECK(expression) do { \
    if (!(expression)) { \
        fprintf(stderr, "Media check failed at line %d: %s\n", __LINE__, #expression); \
        return EXIT_FAILURE; \
    } \
} while (0)

static void warning(const char *operation, const vs_outcome *outcome) {
    fprintf(stderr, "%s warning", operation);
    if (outcome->has_audit_id) {
        fprintf(stderr, " [audit %" PRIu64 "]", outcome->audit_id);
    }
    fprintf(stderr, " %s. %s.\n", outcome->reason, outcome->effect);
}

/* The example.media/1 count method returns a little-endian uint64_t.
 * The expected counts in this test fit in the low byte. */
static int has_count(vs_host *host, uint8_t expected) {
    const vs_request request = {
        .interface_id = "example.media", .major = 1, .operation = "count"
    };
    vs_outcome outcome;
    size_t written = 0;
    uint8_t reply[8] = {0};
    const uint8_t expected_bytes[8] = {expected};
    return vs_invoke(host, &request, reply, sizeof(reply), &written, &outcome) == VS_OK &&
           outcome.action == VS_FULFILLED && written == sizeof(reply) &&
           memcmp(reply, expected_bytes, sizeof(reply)) == 0;
}

static int exercise(vs_host *host) {
    const uint32_t required = VS_CAP_OBSERVE | VS_CAP_INVOKE;
    CHECK((vs_capabilities(host) & required) == required);
    const vs_stream stream = {
        .session_id = 1, .generation = 1, .width = 2, .height = 1, .fps = 60,
        .codec = VS_H264, .bit_depth = 8, .chroma = 420
    };
    const uint8_t original[] = {255, 0, 0, 255, 0, 0, 255, 255};
    uint8_t pixels[sizeof(original)];
    memcpy(pixels, original, sizeof(pixels));
    const vs_plane plane = {.data = pixels, .size = sizeof(pixels), .stride = 8};
    vs_media frame = {
        .kind = VS_RAW_VIDEO, .storage = VS_CPU, .sequence = 1,
        .width = stream.width, .height = stream.height, .format = VS_RGBA8,
        .planes = &plane, .plane_count = 1
    };
    vs_outcome outcome;
    CHECK(vs_observe(host, &stream, &frame, &outcome) == VS_OK);
    CHECK(outcome.action == VS_DEGRADED && outcome.has_audit_id && outcome.audit_id == 1001);
    warning("Observation", &outcome);
    CHECK(has_count(host, 1) && memcmp(pixels, original, sizeof(pixels)) == 0);

    /* Validation must reject an oversized row before dispatching it. */
    frame.width = 3;
    CHECK(vs_observe(host, &stream, &frame, &outcome) == VS_INVALID);
    CHECK(outcome.action == VS_FAILURE && has_count(host, 1));

    frame.width = stream.width;
    ++frame.sequence;
    CHECK(vs_observe(host, &stream, &frame, &outcome) == VS_OK);
    CHECK(outcome.action == VS_FULFILLED && !outcome.has_audit_id);
    CHECK(has_count(host, 2) && memcmp(pixels, original, sizeof(pixels)) == 0);
    return EXIT_SUCCESS;
}

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "Pass the absolute path of the trusted example media module.\n");
        return EXIT_FAILURE;
    }
    vs_host *host = NULL;
    vs_status status = vs_open(argv[1], &host);
    if (status != VS_OK) {
        fprintf(stderr, "Cannot open the media example. %s.\n", vs_status_message(status));
        return EXIT_FAILURE;
    }
    const int result = exercise(host);
    vs_outcome cleanup;
    if (vs_close(host, &cleanup) != VS_OK || cleanup.action != VS_FULFILLED) {
        warning("Cleanup", &cleanup);
    }
    return result;
}
