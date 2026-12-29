/* Read-only observer linked into the test worker. No device or file API. */
#include "streaming_portable.h"

_Static_assert(VS_MAX_PLANES == 4, "expected portable ABI v1 plane bound");

/* Feed the actual v1 C values to the Rust SDK in both processes. */
uint32_t sample_constant(size_t index) {
    static const uint32_t values[] = {
        VS_ABI_VERSION, VS_MAX_BYTES,
        VS_OK, VS_INVALID, VS_INCOMPATIBLE, VS_UNAVAILABLE, VS_UNSUPPORTED,
        VS_FAILED, VS_CONTRACT, VS_BUSY, VS_LIMIT, VS_DENIED,
        VS_PENDING, VS_FULFILLED, VS_FALLBACK, VS_DEGRADED, VS_FAILURE,
        VS_H264, VS_HEVC, VS_AV1, VS_PYROWAVE,
    };
    return index < sizeof(values) / sizeof(*values) ? values[index] : UINT32_MAX;
}

typedef struct {
    unsigned format;
    unsigned stride[VS_MAX_PLANES];
    unsigned rows[VS_MAX_PLANES];
} layout;

/* Expected active 3x3 planes. Odd chroma extents are rounded up. */
static const layout cases[] = {
    { VS_RGBA8, { 12 }, { 3 } },
    { VS_BGRA8, { 12 }, { 3 } },
    { VS_RGB10A2, { 12 }, { 3 } },
    { VS_BGR10A2, { 12 }, { 3 } },
    { VS_RGBA16_FLOAT, { 24 }, { 3 } },
    { VS_NV12, { 3, 4 }, { 3, 2 } },
    { VS_P010, { 6, 8 }, { 3, 2 } },
    { VS_I420, { 3, 2, 2 }, { 3, 2, 2 } },
    { VS_I444, { 3, 3, 3 }, { 3, 3, 3 } },
    { VS_I420P10, { 6, 4, 4 }, { 3, 2, 2 } },
    { VS_I444P10, { 6, 6, 6 }, { 3, 3, 3 } },
};

static int valid(const vs_stream *s, const vs_media *m) {
    if (s->session_id != 41 || s->generation != 4 || s->app_id != 3 ||
        m->kind != VS_RAW_VIDEO || m->storage != VS_CPU || m->height != 3 ||
        m->width != 3 || !m->planes || !m->plane_count || m->plane_count > VS_MAX_PLANES ||
        m->sequence < 1 || m->sequence > 14 || m->timestamp_ns != 100 + m->sequence)
        return 0;
    const layout *expected = &cases[m->sequence > 11 ? 5 : m->sequence - 1];
    if (m->format != expected->format) return 0;
    size_t offset = 0;
    for (size_t i = 0; i < VS_MAX_PLANES; ++i) {
        size_t stride = expected->stride[i];
        if (!stride) return m->plane_count == i;
        if (i >= m->plane_count) return 0;
        const vs_plane *p = &m->planes[i];
        if (!p->data || p->handle || p->offset || p->stride != stride ||
            p->size != stride * expected->rows[i]) return 0;
        for (size_t j = 0; j < p->size; ++j)
            if (p->data[j] != (uint8_t)(17 * m->sequence + offset++)) return 0;
    }
    return 0;
}

static vs_status observe(void *context, const vs_stream *s, const vs_media *m, vs_outcome *out) {
    unsigned *seen = context;
    if (!valid(s, m) || m->sequence != *seen + 1) return VS_INVALID;
    ++*seen;
    if (m->sequence <= 11) {
        out->action = VS_FULFILLED;
        return VS_OK;
    }
    static const unsigned disposition[] = { VS_FALLBACK, VS_DEGRADED, VS_FAILURE };
    *out = (vs_outcome){ .action = disposition[m->sequence - 12],
                         .reason = "Selected test disposition",
                         .effect = "Source bytes remain unchanged" };
    return out->action == VS_FAILURE ? VS_FAILED : VS_OK;
}

static vs_status finish(void *context, vs_outcome *out) {
    if (*(unsigned *)context != 14) return VS_INVALID;
    out->action = VS_FULFILLED;
    return VS_OK;
}

vs_status sample_factory(uint32_t abi, size_t size, vs_plugin *plugin) {
    static unsigned seen;
    if (abi != VS_ABI_VERSION || !plugin || size < sizeof *plugin) return VS_INCOMPATIBLE;
    *plugin = (vs_plugin){ .abi_version = abi, .struct_size = sizeof *plugin,
                           .context = &seen, .destroy = finish, .observe = observe };
    return VS_OK;
}
