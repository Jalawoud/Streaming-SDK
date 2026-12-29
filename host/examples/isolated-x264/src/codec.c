/* x264 CPU-only example. All pointers are private to this worker. */
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <x264.h>

struct encoder {
    x264_t *handle;
    x264_picture_t picture;
    int width;
    int height;
    int64_t next_pts;
    float *offsets;
};

void example_close(struct encoder *enc) {
    if (!enc) return;
    if (enc->handle) x264_encoder_close(enc->handle);
    x264_picture_clean(&enc->picture);
    free(enc->offsets);
    free(enc);
}

struct encoder *example_open(int width, int height, uint32_t numerator,
                            uint32_t denominator, int kbps, int slices) {
    x264_param_t p;
    if (x264_param_default_preset(&p, "ultrafast", "zerolatency") < 0) return NULL;
    p.i_log_level = X264_LOG_NONE;
    p.i_threads = 1;
    p.i_lookahead_threads = 1;
    p.i_width = width;
    p.i_height = height;
    p.i_csp = X264_CSP_I420;
    p.i_bitdepth = 8;
    p.i_fps_num = numerator;
    p.i_fps_den = denominator;
    p.i_timebase_num = denominator;
    p.i_timebase_den = numerator;
    p.rc.i_rc_method = X264_RC_ABR;
    p.rc.i_bitrate = kbps;
    p.rc.i_vbv_max_bitrate = kbps;
    p.rc.i_vbv_buffer_size = (kbps + 3) / 4;
    p.rc.i_aq_mode = X264_AQ_VARIANCE;
    p.rc.f_aq_strength = 1.f;
    p.i_slice_count = slices;
    p.i_frame_reference = 1;
    p.b_repeat_headers = 1;
    p.b_annexb = 1;
    p.vui.i_colorprim = 1;
    p.vui.i_transfer = 1;
    p.vui.i_colmatrix = 1;
    p.vui.b_fullrange = 0;
    if (x264_param_apply_profile(&p, "baseline") < 0) return NULL;
    struct encoder *enc = calloc(1, sizeof *enc);
    if (!enc) return NULL;
    if (x264_picture_alloc(&enc->picture, X264_CSP_I420, width, height) < 0) {
        free(enc);
        return NULL;
    }
    enc->offsets = calloc(((width + 15) / 16) * ((height + 15) / 16), sizeof(float));
    enc->width = width;
    enc->height = height;
    enc->handle = x264_encoder_open(&p);
    if (!enc->handle || !enc->offsets || x264_encoder_maximum_delayed_frames(enc->handle)) {
        example_close(enc);
        return NULL;
    }
    return enc;
}

/* Convert four full-range packed pixels at a time to limited BT.709 I420. */
static void convert(struct encoder *enc, const uint8_t *src, size_t stride, int bgra) {
    x264_image_t *image = &enc->picture.img;
    for (int y = 0; y < enc->height; y += 2) {
        for (int x = 0; x < enc->width; x += 2) {
            int red = 0, green = 0, blue = 0;
            for (int j = y; j < y + 2; ++j) {
                for (int i = x; i < x + 2; ++i) {
                    const uint8_t *p = src + j * stride + 4 * i;
                    const int r = p[bgra ? 2 : 0], g = p[1], b = p[bgra ? 0 : 2];
                    image->plane[0][j * image->i_stride[0] + i] =
                        16 + (47 * r + 157 * g + 16 * b + 128) / 256;
                    red += r;
                    green += g;
                    blue += b;
                }
            }
            image->plane[1][(y / 2) * image->i_stride[1] + x / 2] =
                (131584 - 26 * red - 86 * green + 112 * blue) / 1024;
            image->plane[2][(y / 2) * image->i_stride[2] + x / 2] =
                (131584 + 112 * red - 102 * green - 10 * blue) / 1024;
        }
    }
}

int example_encode(struct encoder *enc, const uint8_t *src, size_t stride,
                   int bgra, int force_idr, const int32_t *regions, size_t count,
                   const uint8_t **bytes, int *keyframe) {
    if (!enc || !src || !bytes || !keyframe || count > 16) return -1;
    convert(enc, src, stride, bgra);
    enc->picture.i_pts = enc->next_pts++;
    enc->picture.i_type = force_idr ? X264_TYPE_IDR : X264_TYPE_AUTO;
    enc->picture.prop.quant_offsets = NULL;
    if (count) {
        const int cols = (enc->width + 15) / 16, rows = (enc->height + 15) / 16;
        memset(enc->offsets, 0, cols * rows * sizeof(float));
        for (size_t i = 0; i < count; ++i) {
            const int32_t *r = regions + 5 * i;
            if (r[0] < 0 || r[1] < 0 || r[2] < 1 || r[3] < 1 ||
                r[0] > enc->width - r[2] || r[1] > enc->height - r[3] ||
                r[4] < -12 || r[4] > 12) return -1;
            for (int y = r[1] / 16; y <= (r[1] + r[3] - 1) / 16; ++y)
                for (int x = r[0] / 16; x <= (r[0] + r[2] - 1) / 16; ++x)
                    enc->offsets[y * cols + x] = (float)r[4];
        }
        enc->picture.prop.quant_offsets = enc->offsets;
    }
    x264_picture_t out;
    x264_nal_t *nal = NULL;
    int nals = 0;
    int n = x264_encoder_encode(enc->handle, &nal, &nals, &enc->picture, &out);
    if (n <= 0 || !nal || nals < 1 || out.i_pts != enc->picture.i_pts) return -1;
    *bytes = nal[0].p_payload;
    *keyframe = out.b_keyframe;
    return n;
}
