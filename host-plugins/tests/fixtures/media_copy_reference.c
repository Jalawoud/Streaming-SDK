/* Trusted baseline. Link only the fixture that the test just built.
 * No installed plugin directory or user-selected library is searched. */
#define _POSIX_C_SOURCE 200809L
#include "streaming_portable.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#if defined(_WIN32)
#include <windows.h>
static uint64_t nanos(void) {
    LARGE_INTEGER now, rate;
    QueryPerformanceCounter(&now);
    QueryPerformanceFrequency(&rate);
    return (uint64_t)((double)now.QuadPart * 1e9 / (double)rate.QuadPart);
}
#else
#include <time.h>
static uint64_t nanos(void) {
    struct timespec now;
    clock_gettime(CLOCK_MONOTONIC, &now);
    return (uint64_t)now.tv_sec * 1000000000 + now.tv_nsec;
}
#endif

extern vs_status streaming_plugin_v1(uint32_t, size_t, vs_plugin *);

int main(void) {
    vs_plugin plugin = {0};
    if (streaming_plugin_v1(VS_ABI_VERSION, sizeof plugin, &plugin) != VS_OK ||
        !plugin.observe || !plugin.destroy) return 1;
    const vs_stream stream = {
        .session_id = 33, .generation = 81, .app_id = 7, .codec = VS_HEVC,
        .width = 1920, .height = 1080, .fps = 120, .bitrate_bps = 12000000,
        .bit_depth = 8, .chroma = 420, .flags = VS_RESUMING | VS_AUDIO, .audio_duration_ms = 5
    };
    uint8_t *hd = malloc(8294400);
    if (!hd) return 2;
    memset(hd, 0x36, 8294400);
    for (size_t row = 0; row < 1080; ++row) hd[7680 * row] = (uint8_t)row;
    const uint8_t video[] = {0,0,1,0x26,0xff,0x53}, opus[] = {0xf8,0xff,0xfe};
    const vs_plane planes[] = {
        {.data = hd, .size = 8294400, .stride = 7680, .acquire_fence = -1},
        {.data = video, .size = sizeof video, .acquire_fence = -1},
        {.data = opus, .size = sizeof opus, .acquire_fence = -1}
    };
    vs_media cases[] = {
        {.kind=VS_RAW_VIDEO,.storage=VS_CPU,.sequence=17,.timestamp_ns=117,
         .width=1920,.height=1080,.format=VS_BGRA8,.planes=&planes[0],.plane_count=1},
        {.kind=VS_CODED_VIDEO,.storage=VS_CPU,.sequence=17,.timestamp_ns=117,
         .format=VS_HEVC,.flags=VS_KEYFRAME,.planes=&planes[1],.plane_count=1},
        {.kind=VS_OPUS,.storage=VS_CPU,.sequence=24,.planes=&planes[2],.plane_count=1}
    };
    const char *names[] = {"bgra1080","video","opus"};
    for (unsigned i = 0; i < 3; ++i) {
        uint64_t start = nanos();
        for (unsigned n = 0; n < 96; ++n) {
            vs_outcome out = {0};
            if (plugin.observe(plugin.context, &stream, &cases[i], &out) != VS_OK ||
                out.action != VS_FULFILLED) return 3;
        }
        printf("trusted_callback source=%s samples=96 copied_bytes=0 total_ns=%" PRIu64 "\n",
            names[i], nanos() - start);
    }
    vs_outcome out = {0};
    cases[2].planes = &planes[1];
    if (plugin.observe(plugin.context, &stream, &cases[2], &out) == VS_OK) return 4;
    free(hd);
    memset(&out, 0, sizeof out);
    return plugin.destroy(plugin.context, &out) == VS_OK ? 0 : 5;
}
