/* Fixed-sample validator. A callback only succeeds after observing the
 * expected bytes, stream, timing and flags. It has no output or file API. */
#define _POSIX_C_SOURCE 200809L
#include "streaming_portable.h"
#include <string.h>
#if defined(_WIN32)
#include <windows.h>
#else
#include <time.h>
#endif

static int valid(const vs_stream *stream, const vs_media *media) {
    static const uint8_t video[] = {0, 0, 1, 0x26, 0xff, 0x53};
    static const uint8_t opus[] = {0xf8, 0xff, 0xfe};
    const vs_plane *p = media->planes;
    if (stream->session_id != 33 || stream->generation != 81 ||
        stream->app_id != 7 || stream->codec != VS_HEVC ||
        media->storage != VS_CPU || !media->plane_count)
        return 0;
    for (size_t i = 0; i < media->plane_count; ++i)
        if (!p[i].data || p[i].handle || p[i].offset) return 0;
    if (media->kind == VS_OPUS)
        return media->sequence == 24 && media->timestamp_ns == 0 &&
               p->size == sizeof opus && !memcmp(p->data, opus, sizeof opus);
    if (media->timestamp_ns != 100 + media->sequence) return 0;
    if (media->kind == VS_CODED_VIDEO) {
        unsigned expected = media->sequence == 17 ? VS_KEYFRAME : VS_AFTER_INVALIDATION;
        return media->format == VS_HEVC && media->flags == expected && p->size == sizeof video &&
               !memcmp(p->data, video, sizeof video);
    }
    if (media->kind != VS_RAW_VIDEO || media->sequence != 17) return 0;
    if (media->format == VS_BGRA8) {
        if (media->width != 1920 || media->height != 1080 || media->plane_count != 1 ||
            p->stride != 7680 || p->size != 8294400) return 0;
        /* One marker in each scanline, plus the final active byte. */
        for (size_t row = 0; row < 1080; ++row)
            if (p->data[row * p->stride] != (uint8_t)row) return 0;
        return p->data[p->size - 1] == 0x36;
    }
    if (media->width == 2 && media->height == 2) {
        static const uint8_t sampled_y[] = {1, 3, 7, 9};
        static const uint8_t sampled_uv[] = {10, 11};
        return media->format == VS_NV12 && media->plane_count == 2 &&
               p[0].stride == 2 && p[0].size == sizeof sampled_y &&
               p[1].stride == 2 && p[1].size == sizeof sampled_uv &&
               !memcmp(p[0].data, sampled_y, sizeof sampled_y) &&
               !memcmp(p[1].data, sampled_uv, sizeof sampled_uv);
    }
    if (media->width != 3 || media->height != 3 || media->format != VS_NV12 ||
        media->plane_count != 2 || p[0].stride != 3 || p[1].stride != 4 ||
        p[0].size != 9 || p[1].size != 8) return 0;
    for (size_t i = 0; i < 9; ++i) if (p[0].data[i] != i + 1) return 0;
    for (size_t i = 0; i < 8; ++i) if (p[1].data[i] != i + 10) return 0;
    return 1;
}

static vs_status observe(void *context, const vs_stream *s, const vs_media *m, vs_outcome *out) {
    (void)context;
    if (!valid(s, m)) {
        *out = (vs_outcome){ .action = VS_FAILURE, .reason = "Fixture data mismatch",
                             .effect = "No observation confirmed" };
        return VS_INVALID;
    }
    if (m->sequence == 99) {
#if defined(_WIN32)
        Sleep(1500);
#else
        struct timespec delay = {1, 500000000};
        nanosleep(&delay, NULL);
#endif
    }
    if (m->sequence == 18) {
        *out = (vs_outcome){ .action = VS_DEGRADED, .reason = "Fixture status changed",
                             .effect = "The original video is unchanged" };
    } else if (m->sequence == 19) {
        *out = (vs_outcome){ .action = VS_FALLBACK, .reason = "Fixture selected a fallback",
                             .effect = "The original video is unchanged" };
    } else {
        out->action = VS_FULFILLED;
    }
    return VS_OK;
}

static vs_status close_observer(void *context, vs_outcome *out) {
    (void)context;
    out->action = VS_FULFILLED;
    return VS_OK;
}

VS_EXPORT vs_status streaming_plugin_v1(uint32_t abi, size_t size, vs_plugin *plugin) {
    if (abi != VS_ABI_VERSION || !plugin || size < sizeof *plugin) return VS_INCOMPATIBLE;
    *plugin = (vs_plugin){ .abi_version = abi, .struct_size = sizeof *plugin,
                           .destroy = close_observer, .observe = observe };
    return VS_OK;
}
