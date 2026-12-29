/* Local CPU encoding only. No devices, files, external inputs or callbacks.
 * A receipt combines packet length and content CRC after checking the decode. */
#include <libavcodec/avcodec.h>
#include <libavutil/crc.h>
#include <opus/opus.h>
#include <stdint.h>

static uint64_t receipt(const uint8_t *data, int size) {
    /* Use the reflected CRC here. FFV1 already appends its own big-endian
     * check value, so the big-endian CRC of a complete packet can be zero. */
    const AVCRC *table = av_crc_get_table(AV_CRC_32_IEEE_LE);
    if (!table || size <= 0) return 0;
    return ((uint64_t)size << 32) | av_crc(table, 0, data, size);
}

static uint8_t pixel(int plane, int x, int y) {
    return (uint8_t)(plane * 37 + (x / 5) * 11 + (y / 9) * 13);
}

uint64_t checked_video(int width, int height, int fps) {
    if (width != 320 || height != 256 || fps != 60) return 0;
    const AVCodec *enc = avcodec_find_encoder(AV_CODEC_ID_FFV1);
    const AVCodec *dec = avcodec_find_decoder(AV_CODEC_ID_FFV1);
    if (!enc || !dec) return 0;

    uint64_t result = 0;
    AVCodecContext *encoder = avcodec_alloc_context3(enc);
    AVCodecContext *decoder = avcodec_alloc_context3(dec);
    AVCodecParameters *params = avcodec_parameters_alloc();
    AVFrame *input = av_frame_alloc(), *output = av_frame_alloc();
    AVPacket *packet = av_packet_alloc();
    if (!encoder || !decoder || !params || !input || !output || !packet) goto done;
    encoder->width = input->width = width;
    encoder->height = input->height = height;
    encoder->pix_fmt = input->format = AV_PIX_FMT_YUV420P;
    encoder->time_base = (AVRational){1, fps};
    encoder->flags |= AV_CODEC_FLAG_BITEXACT;
    encoder->thread_count = decoder->thread_count = 1;
    if (avcodec_open2(encoder, enc, NULL) < 0 ||
        avcodec_parameters_from_context(params, encoder) < 0 ||
        avcodec_parameters_to_context(decoder, params) < 0 ||
        avcodec_open2(decoder, dec, NULL) < 0 || av_frame_get_buffer(input, 32) < 0)
        goto done;

    input->pts = 1;
    for (int p = 0; p < 3; ++p)
        for (int y = 0; y < (height >> (p != 0)); ++y)
            for (int x = 0; x < (width >> (p != 0)); ++x)
                input->data[p][y * input->linesize[p] + x] = pixel(p, x, y);

    if (avcodec_send_frame(encoder, input) < 0 ||
        avcodec_receive_packet(encoder, packet) < 0 || !(packet->flags & AV_PKT_FLAG_KEY) ||
        avcodec_send_packet(decoder, packet) < 0 ||
        avcodec_receive_frame(decoder, output) < 0 || output->format != input->format ||
        output->width != width || output->height != height || output->pts != input->pts)
        goto done;
    for (int p = 0; p < 3; ++p)
        for (int y = 0; y < (height >> (p != 0)); ++y)
            for (int x = 0; x < (width >> (p != 0)); ++x)
                if (output->data[p][y * output->linesize[p] + x] != pixel(p, x, y)) goto done;

    result = receipt(packet->data, packet->size);
done:
    av_packet_free(&packet);
    av_frame_free(&input);
    av_frame_free(&output);
    avcodec_parameters_free(&params);
    avcodec_free_context(&encoder);
    avcodec_free_context(&decoder);
    return result;
}

uint64_t checked_audio(void) {
    int err = OPUS_OK;
    OpusEncoder *encoder = opus_encoder_create(48000, 1, OPUS_APPLICATION_RESTRICTED_LOWDELAY, &err);
    if (!encoder) return 0;
    OpusDecoder *decoder = opus_decoder_create(48000, 1, &err);
    uint64_t result = 0;
    if (decoder) {
        /* Two synthetic impulses, no host microphone or playback source. */
        const opus_int16 input[480] = {[48] = 12000, [240] = -12000};
        opus_int16 output[480];
        uint8_t packet[1275];
        int bytes = opus_encode(encoder, input, 480, packet, sizeof(packet));
        if (bytes > 0 && opus_decode(decoder, packet, bytes, output, 480, 0) == 480) {
            int active = 0;
            for (int i = 0; i < 480; ++i) {
                if (output[i] < -100 || output[i] > 100) ++active;
            }
            if (active > 1) result = receipt(packet, bytes);
        }
        opus_decoder_destroy(decoder);
    }
    opus_encoder_destroy(encoder);
    return result;
}
