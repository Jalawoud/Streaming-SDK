/* Only synthetic controller messages and cleartext RTP test datagrams. */
#include "stream_compat.h"
#include "pyro/packets.h"
#include <stdlib.h>
/* Keep checks active in every profile and independent of the CRT assert ABI. */
#define CHECK(condition) do { if (!(condition)) abort(); } while (0)
#include <string.h>

static void receive(void *opaque, const VsFrameV1 *frame) {
    CHECK(frame->version == 1 && frame->size == sizeof(*frame));
    CHECK(frame->sequence == 7 && frame->rtp == 90000 && frame->flags == VS_INDEPENDENT);
    CHECK(frame->critical == 2 && frame->count == 3 && frame->bytes == 484);
    CHECK(frame->receive_us == 100 && frame->reassembled_us == 100);
    const unsigned sizes[] = {232, 240, 12};
    size_t offset = 0;
    for (size_t i = 0; i < 3; ++i) {
        CHECK(frame->packets[i].flags == VS_RECORD_START && frame->packets[i].size == sizes[i]);
        for (size_t j = 0; j < sizes[i]; ++j) CHECK(frame->data[offset++] == (160 + i));
    }
    ++*(unsigned *)opaque;
}

unsigned fixture_receive(const uint8_t *packets, size_t stride) {
    CHECK(VS_RECORDS == 1 && VS_LENGTH_PREFIXED == 2 && VS_COMPLETE == 3);
    CHECK(VS_FOUNDATION == 4 && VS_STANDARD == 5 && VS_HELIOS == 6);
    CHECK(VS_TEN_BIT == 1 && VS_YUV444 == 2 && VS_HDR == 4 && VS_LEGACY == 8 && VS_LZ4 == 16);
    CHECK(VS_INDEPENDENT == 1 && VS_HDR_ACTIVE == 2);
    CHECK(VS_LOST == 1 && VS_RECORD_START == 2);
    CHECK(STREAMING_PYRO_LOST == 1 && STREAMING_PYRO_RECORD_START == 2);
    CHECK(STREAMING_PYRO_MAX_PACKETS == 4096 && STREAMING_PYRO_SKIP_FRAME == -2);
    const uint8_t sdp[] = "a=rtpmap:99 PYROWAVE/90000\r\n";
    char reply[512];
    CHECK(vs_pyrowave_announce(8388608,0,0,0,sdp,sizeof(sdp)-1,reply,sizeof reply) == VS_RECORDS);
    CHECK(strstr(reply,"bitStreamFormat:3") && strstr(reply,"pyrowaveFeatures:1"));
    unsigned seen = 0;
    VsFrameCallback cb = receive;
    VsReceiver *receiver = vs_receiver_create(VS_RECORDS,256,0);
    CHECK(receiver && stride == 272);
    for (size_t i = 0; i < 3; ++i)
        CHECK(vs_receiver_push(receiver,packets + stride*i,stride,100,101,cb,&seen) == (int)(i == 2));
    CHECK(seen == 1 && vs_receiver_push(receiver,NULL,0,2000,0,cb,&seen) == 0);
    vs_receiver_destroy(receiver);
    return seen;
}

void fixture_controller(void) {
    const uint8_t haptic[] = {1,1,3,0,42,0,0,0,1,0,0,0,0,255,23,33};
    CHECK(vs_controller_feedback(0x5601,haptic,sizeof haptic) == 3);
    CHECK(vs_controller_feedback(0x5601,haptic,sizeof haptic - 1) == -1);
    const uint8_t binding[] = {0,0,0,16,9,0,0,85,4,0,1,0,23,0,0,0,0,0,0,0};
    const uint8_t status[] = {0,0,0,8,10,0,0,85,1,3,0,0};
    const uint8_t opus[] = {0xc8,0xff};
    const uint8_t microphone[] = {1,1,2,0,21,0,0,0,3,0,2,0,0xc8,0xff};
    const uint8_t descriptor[76] = {1};
    const uint8_t attributes[84] = {0,0,0,80,8,0,0,85,3,1};
    uint8_t out[96];
    CHECK(vs_controller_binding(4,23,out,sizeof out) == sizeof binding && !memcmp(out,binding,sizeof binding));
    CHECK(vs_controller_status(1,3,out,sizeof out) == sizeof status && !memcmp(out,status,sizeof status));
    CHECK(vs_controller_opus(2,21,3,opus,sizeof opus,out,sizeof out) == sizeof microphone &&
           !memcmp(out,microphone,sizeof microphone));
    CHECK(vs_controller_attributes(3,descriptor,sizeof descriptor,out,sizeof out) == sizeof attributes &&
           !memcmp(out,attributes,sizeof attributes));
    CHECK(vs_controller_attributes(3,descriptor,sizeof descriptor,out,sizeof attributes - 1) == 0);
}
