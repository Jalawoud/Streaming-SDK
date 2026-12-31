// Minimal two-role SDR example. Keep a private copy of source luma in the
// filter, then shade it directly into the viewer's differently sized target.
// This fixture handles one pending frame. Keep a bounded history for playback
// with decode-ahead, matching sequence and RTP before sampling.
#include "../draw_quad.h"

static struct {
    uint8_t *data;
    uint32_t w, h, sequence, rtp;
    int ready;
} source;

static void *start_filter(const StreamingOpenV1 *p) {
    if (!p->width || !p->height || p->width > 8192 || p->height > 8192 ||
        (p->format & STREAMING_FORMAT_TEN_BIT) || source.data) return NULL;
    source.w = p->width;
    source.h = p->height;
    source.data = malloc((size_t)source.w * source.h);
    return source.data;
}
static void reset(void *p) { (void)p; source.ready = 0; }
static void stop_filter(void *p) {
    free(p);
    source.data = NULL;
    reset(NULL);
}
static int32_t keep(void *p, uint8_t *data, size_t size, const StreamingFrameMeta *meta) {
    const size_t n = (size_t)source.w * source.h;
    if (size < n) return -1;
    memcpy(p, data, n);
    source.sequence = meta->tags[0];
    source.rtp = meta->tags[1];
    source.ready = 1;
    return 0;
}

static Quad shader;
static GLuint plane;
static void *start_draw(const StreamingOpenV1 *p) {
#ifdef REQUIRE_ISOLATION
    if (!(p->flags & STREAMING_OPEN_ISOLATED)) return NULL;
#endif
#ifdef REQUIRE_HARDWARE
    const char *renderer = (const char *)glGetString(GL_RENDERER);
    if (!(p->flags & STREAMING_DRAW_ACCELERATED) || !renderer ||
        strstr(renderer, "llvmpipe") || strstr(renderer, "softpipe")) return NULL;
#endif
    return quad_open(&shader, lent_device(p),
        "c = vec4(vec3(clamp((c.r * 255. - 16.) / 219., 0., 1.)), 1.);") ? &shader : NULL;
}
static void stop_draw(void *p) {
    glDeleteTextures(1, &plane);
    plane = 0;
    quad_close(p);
}
static int32_t draw(void *p, const StreamingDrawFrameV1 *f) {
    if (!source.ready || !f->frame || source.sequence != f->frame->tags[0] ||
        source.rtp != f->frame->tags[1] || f->colour != STREAMING_COLOUR_SRGB) return 0;
    if (!plane) glGenTextures(1, &plane);
    glActiveTexture(GL_TEXTURE0);
    glBindTexture(GL_TEXTURE_2D, plane);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 1);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_R8, source.w, source.h, 0, GL_RED, GL_UNSIGNED_BYTE, source.data);
    glPixelStorei(GL_UNPACK_ALIGNMENT, 4);
    const float flipped[] = {0, 1, 1, -1};
    quad_draw(p, f->context, (void *)(uintptr_t)plane, flipped, f->picture.destination, 0);
    return 1;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_provider_v1(const char *contract) {
    static const StreamingMediaV1 filter = {
        .version=STREAMING_MEDIA_ABI, .size=sizeof(filter), .id="core.video-filter.scale-luma",
        .contract="video-filter/1", .open=start_filter, .close=stop_filter, .reset=reset, .filter=keep,
    };
    static const StreamingDrawMediaV1 effect = {
        .base={.version=STREAMING_MEDIA_ABI, .size=sizeof(effect), .id="core.video-draw.scale-luma",
               .contract="video-draw/1", .open=start_draw, .close=stop_draw}, .effect=draw,
    };
    return !strcmp(contract, filter.contract) ? &filter :
           !strcmp(contract, effect.base.contract) ? &effect.base : NULL;
}
