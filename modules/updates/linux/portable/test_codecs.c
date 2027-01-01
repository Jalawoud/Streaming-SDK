// Compile against the matching FFmpeg headers. Run with the private loader.
// Compare stdout with the full runtime on the same CPU, once per product.
#include <assert.h>
#include <stdio.h>
#include <string.h>
#include <libavcodec/avcodec.h>
#include <libavutil/hwcontext.h>
#include <libavutil/imgutils.h>
#include <libavutil/sha.h>

static void describe(const AVCodec *codec) {
    assert(codec);
    printf("%s", codec->name);
    for (int i = 0;; ++i) {
        const AVCodecHWConfig *hw = avcodec_get_hw_config(codec, i);
        if (!hw) break;
        printf(" %d/%d/%d", hw->device_type, hw->pix_fmt, hw->methods);
    }
    puts("");
}

static void pixels(AVFrame *frame) {
    unsigned char data[256 * 256 * 4], hash[32];
    int len = av_image_copy_to_buffer(data, sizeof data,
                                     (const uint8_t *const *)frame->data, frame->linesize,
                                     frame->format, frame->width, frame->height, 1);
    assert(len > 0);
    struct AVSHA *sha = av_sha_alloc();
    assert(sha && av_sha_init(sha, 256) == 0);
    av_sha_update(sha, data, len);
    av_sha_final(sha, hash);
    av_free(sha);
    for (int i = 0; i < 32; ++i) printf("%02x", hash[i]);
    puts("");
}

// One intra frame, in the same packet-oriented format consumed by the SDK.
static void decode(const AVCodec *decoder, const char *filename) {
    AVCodecContext *ctx = avcodec_alloc_context3(decoder);
    ctx->thread_count = 1;
    assert(avcodec_open2(ctx, decoder, NULL) == 0);
    FILE *input = fopen(filename, "rb");
    assert(input && !fseek(input, 0, SEEK_END));
    int size = ftell(input);
    rewind(input);
    AVPacket *packet = av_packet_alloc();
    assert(size > 0 && av_new_packet(packet, size) == 0);
    assert(fread(packet->data, 1, size, input) == (size_t)size);
    fclose(input);
    assert(avcodec_send_packet(ctx, packet) == 0);
    av_packet_free(&packet);
    AVFrame *frame = av_frame_alloc();
    int result = avcodec_receive_frame(ctx, frame);
    if (result == AVERROR(EAGAIN)) {
        assert(avcodec_send_packet(ctx, NULL) == 0);
        result = avcodec_receive_frame(ctx, frame);
    }
    assert(result == 0);
    pixels(frame);
    av_frame_free(&frame);
    avcodec_free_context(&ctx);
}

static void encode(const AVCodec *encoder, const char *filename, int depth) {
    AVCodecContext *ctx = avcodec_alloc_context3(encoder);
    ctx->width = 128;
    ctx->height = 128;
    ctx->pix_fmt = depth == 8 ? AV_PIX_FMT_YUV420P : AV_PIX_FMT_YUV420P10LE;
    ctx->time_base = (AVRational){1, 60};
    ctx->framerate = (AVRational){60, 1};
    ctx->thread_count = 1;
    ctx->gop_size = 60;
    ctx->bit_rate = 2000000;
    AVDictionary *opts = NULL;
    if (encoder->id == AV_CODEC_ID_HEVC)
        av_dict_set(&opts, "x265-params", "pools=none:frame-threads=1", 0);
    if (encoder->id == AV_CODEC_ID_AV1)
        av_dict_set(&opts, "svtav1-params", "lp=1", 0);
    assert(avcodec_open2(ctx, encoder, &opts) == 0);
    av_dict_free(&opts);
    AVFrame *frame = av_frame_alloc();
    frame->pts = 0;
    frame->width = ctx->width;
    frame->height = ctx->height;
    frame->format = ctx->pix_fmt;
    assert(av_frame_get_buffer(frame, 32) == 0);
    for (int p = 0; p < 3; ++p) {
        int extent = p == 0 ? 128 : 64;
        for (int y = 0; y < extent; ++y) {
            unsigned char *row = frame->data[p] + frame->linesize[p] * y;
            for (int x = 0; x < extent; ++x) {
                int pattern = (x * 7 + y * 3 + p * 41) % 224 + 16;
                if (depth == 8) row[x] = pattern;
                else ((uint16_t *)row)[x] = pattern * 4 + x % 4;
            }
        }
    }
    assert(avcodec_send_frame(ctx, frame) == 0);
    av_frame_free(&frame);
    AVPacket *packet = av_packet_alloc();
    int result = avcodec_receive_packet(ctx, packet);
    if (result == AVERROR(EAGAIN)) {
        assert(avcodec_send_frame(ctx, NULL) == 0);
        result = avcodec_receive_packet(ctx, packet);
    }
    assert(result == 0);
    FILE *output = fopen(filename, "wb");
    assert(output && fwrite(packet->data, 1, packet->size, output) == (size_t)packet->size);
    assert(fclose(output) == 0);
    av_packet_free(&packet);
    avcodec_free_context(&ctx);
}

int main(int argc, char **argv) {
    assert(argc == 3);
    int host = strcmp(argv[1], "Amaterasu") == 0;
    assert(host || strcmp(argv[1], "Tsuki") == 0);
    enum AVCodecID ids[] = {AV_CODEC_ID_H264, AV_CODEC_ID_HEVC, AV_CODEC_ID_AV1};
    const char *software[] = {"libx264", "libx265", "libsvtav1"};
    const char *hardware[] = {"nvenc", "qsv", "amf", "vaapi", "vulkan"};
    describe(avcodec_find_decoder_by_name("av1"));
    for (int i = 0; i < 3; ++i) {
        const char *name = avcodec_get_name(ids[i]);
        const AVCodec *decoder = avcodec_find_decoder(ids[i]);
        describe(decoder);
        const AVCodec *enc = avcodec_find_encoder_by_name(software[i]);
        if (host) {
            describe(enc);
            for (int j = 0; j < 5; ++j) {
                char key[64];
                snprintf(key, sizeof key, "%s_%s", name, hardware[j]);
                describe(avcodec_find_encoder_by_name(key));
            }
        }
        for (int depth = 8; depth <= 10; depth += 2) {
            char path[1024];
            snprintf(path, sizeof path, "%s/%s-%d", argv[2], name, depth);
            if (host) encode(enc, path, depth);
            decode(decoder, path);
        }
    }
    return 0;
}
