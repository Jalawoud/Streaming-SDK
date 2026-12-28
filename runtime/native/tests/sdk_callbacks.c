// Standalone Linux contract test. This host supplies synthetic post-connect
// inputs to a separately compiled provider. It links no Moonlight code.
#include "provider_extensions.h"
#include <assert.h>
#include <dlfcn.h>
#include <string.h>

static void session(void *ctx, const StreamingSessionHooksExV1 *table) {
    const StreamingSessionHooksV1 *h = &table->hooks;
    const char connection[] = "{\"app\":42,\"messages\":[24576,24577,90113,24578,24579]}";
    h->connected(ctx, (const uint8_t *)connection, sizeof(connection)-1);
    const uint8_t data[] = {1,99};
    h->arrival(ctx, &(StreamingArrivalV1){42,90,2,1,15,3,20,22}, data);
    h->decoded(ctx, &(StreamingDecodedV1){42,90,33,55});
    h->block(ctx, &(StreamingBlockV1){42,0,1,6,2,5,1,STREAMING_BLOCK_RECOVERED});
    h->gap(ctx, 10);
    StreamingCountersV1 counters = {
        .outcomes={[STREAMING_BLOCK_RECOVERED]={1,6,2,5,1}, [STREAMING_BLOCK_COMPLETE]={10,10,10,10,10}},
        .frames_recovered=1, .datagrams=1, .wire_bytes=1420, .invalid=1, .late=1,
        .reordered=1, .duplicates=1, .idr_requests=1, .rfi_requests=1,
        .queue_depth=3, .queue_drops=2, .assembled=1, .decoded=1
    };
    table->counters(ctx, &counters);
    h->presentation(ctx, &(StreamingPresentationV1){.kind=STREAMING_PRESENT_CALL,.id=77,.time_us=80});
    h->presentation(ctx, &(StreamingPresentationV1){.kind=STREAMING_SUBMISSION,.id=77,.frame=42,.accepted=1});
    h->presentation(ctx, &(StreamingPresentationV1){.kind=STREAMING_DISPLAY,.id=77,.time_us=88});
    h->presentation(ctx, &(StreamingPresentationV1){.kind=STREAMING_DISJOINT});
    h->clock(ctx, &(StreamingAudioClockV1){240,100,48000,7});
    h->message(ctx, 24576, data, 2);
    uint8_t buf[65536];
    StreamingProposalV1 out = {0};
    for (unsigned i=0; i<7; ++i) {
        int code = h->poll(ctx, 123+i, &out, buf, sizeof(buf));
        assert(out.tag==i+1 && out.length<=sizeof(buf));
        if (i==1) {
            assert(code==STREAMING_HOOK_REQUEST && buf[0]=='{');
            h->result(ctx, out.tag, 1, (const uint8_t *)"{}", 2);
        } else if (i==4 || i==5) {
            assert(code==STREAMING_HOOK_MESSAGE && out.message==24578 && out.length==1 && buf[0]==8);
            h->result(ctx, out.tag, i==4, NULL, 0);
        } else if (i==6) {
            assert(code==STREAMING_HOOK_MESSAGE && out.message==24579 && out.length==72);
            h->result(ctx, out.tag, 1, NULL, 0);
        } else {
            assert(code==STREAMING_HOOK_MESSAGE);
            assert(out.message==(i==0 ? 24576u : i==2 ? 24577u : 24577u | (1u<<16)));
            h->result(ctx, out.tag, i!=0, NULL, 0);
        }
    }
}

static void desktop(void *ctx, const StreamingMapperV1 *m) {
    StreamingFocusedEventV1 e = {.base={.kind=STREAMING_FOCUSED_POLL}, .now_us=123,
                          .viewport={.source={0,0,1,1}}};
    StreamingInputReportV1 out[16] = {0};
    assert(m->map(ctx, &e, out, 16)==8);
    for (int i=0; i<4; ++i) {
        assert(out[i].base.kind==STREAMING_SEND_KEY && out[i].base.y==1);
        assert(out[i].base.x==out[7-i].base.x && out[7-i].base.y==0);
    }
    e.now_us=456;
    e.contacts_supported=1;
    assert(m->map(ctx, &e, out, 16)==7);
    assert(out[0].base.kind==STREAMING_SEND_BUTTON && out[1].base.kind==STREAMING_SEND_RELATIVE);
    assert(out[2].base.kind==STREAMING_SEND_TOUCH && out[2].pressure==0.7f);
    assert(out[3].base.kind==STREAMING_SEND_PEN && out[3].tilt==30);
    assert(out[4].base.kind==STREAMING_SET_POINTER && out[4].base.y==0);
    assert(out[5].base.kind==STREAMING_LOCAL_ACTION && out[5].base.x==STREAMING_LOCAL_FULLSCREEN);
    assert(out[6].base.kind==STREAMING_PAD_BUTTONS && out[6].base.x==0x1000);
    m->base.reset(ctx);
}

static void controllers(void *ctx, const StreamingPadSourceV2 *p) {
    StreamingControllerV1 pads[16] = {0};
    assert(p->controller.base.controllers(ctx, pads, 16)==3);
    StreamingPadDetailsV2 d = {0};
    assert(p->details(ctx,&d)==1 && d.motion && d.fingers);
    uint8_t descriptor[76];
    assert(pads[0].family==4 && (d.capabilities & 0x4000));
    assert(p->attributes(ctx,0,descriptor,sizeof(descriptor))==76 && descriptor[75]==13);
    assert(p->attributes(ctx,0,descriptor,sizeof(descriptor)-1)<0);
    StreamingSurfaceV1 s = {0};
    assert(p->surface(ctx,1,&s)==1 && s.fingers==2 && s.contact[1][0]==0.75f);
    uint8_t state, percent;
    assert(p->attached(ctx,1)==1 && p->attached(ctx,2)==1 && p->attached(ctx,3)==0);
    if (p->battery_at) {
        assert(p->battery_at(ctx,1,&state,&percent)==1 && state==2 && percent==77);
        assert(p->battery_at(ctx,2,&state,&percent)==0 && p->attached(ctx,2)==1);
    }
    p->feedback(ctx,&(StreamingFeedbackV1){.kind=STREAMING_MOTORS,.low=7});
    if (p->controller.base.capabilities & STREAMING_DATA_VIEW) {
        const StreamingPadSourceExV2 *ext = (const StreamingPadSourceExV2*)p;
        assert(p->controller.base.size == sizeof(*ext));
        uint8_t data[4096] = {[4095]=3};
        StreamingDataViewV1 view = {.size=sizeof(view),.encoding="application/octet-stream",
                              .data=data,.bytes=sizeof(data),.record_bytes=sizeof(data)};
        ext->payload(ctx,STREAMING_DEVICE_REPORT,0,&view);
        view.encoding="pcm_s16le"; view.rate=48000; view.channels=2; view.frame_bytes=4;
        ext->payload(ctx,STREAMING_WAVEFORM,1,&view);
    } else {
        assert(p->controller.base.size==sizeof(StreamingPadSourceV2));
        p->feedback(ctx,&(StreamingFeedbackV1){.kind=STREAMING_WAVEFORM,.bytes=960,.data={[959]=3}});
        p->feedback(ctx,&(StreamingFeedbackV1){.kind=STREAMING_DEVICE_REPORT,.bytes=1,.data={3}});
    }
    p->feedback(ctx,&(StreamingFeedbackV1){.kind=STREAMING_LOCAL_MOTORS,.duration_ms=25});
    p->feedback(ctx,&(StreamingFeedbackV1){.kind=STREAMING_FEEDBACK_RESET});
}

static void video(void *ctx, const StreamingVideoLayerV2 *v) {
    StreamingViewportV1 view = {.source={0,0,1,1},.destination={0,0,1,1}};
    StreamingFrameMeta meta = {0};
    uint8_t pixels[6] = {0};
    assert(v->base.filter(ctx, pixels, sizeof(pixels), &meta)==0 && pixels[0]==43);
    v->viewport(ctx, &view);
    assert(view.source[2]==0.5f);
    if (v->redraw) {
        assert(!v->extra && !v->schedule && v->redraw(ctx,100)==1);
        v->submitted(ctx,1,1);
    } else {
        uint32_t offsets[4];
        assert(v->schedule(ctx,&meta,16000,offsets,1)==0);
        assert(v->schedule(ctx,&meta,16000,offsets,4)==2);
        assert(offsets[0]==4000 && offsets[1]==12000);
        for (unsigned i=0; i<2; ++i) {
            uint8_t copy[sizeof(pixels)];
            memcpy(copy,pixels,sizeof(copy));
            assert(v->extra(ctx,copy,sizeof(copy),&meta,100+offsets[i],i)==1 && copy[0]==44+i);
            v->submitted(ctx,1,1);
        }
    }
}

int main(int argc, char **argv) {
    assert(argc==2);
    void *module=dlopen(argv[1],RTLD_NOW|RTLD_LOCAL);
    assert(module);
    const StreamingMediaV1 *(*get)(void)=dlsym(module,"streaming_get_media_v1");
    assert(get);
    const StreamingMediaV1 *base=get();
    assert(base && base->version==STREAMING_MEDIA_ABI);
    StreamingOpenV1 info={.size=sizeof(info),.width=2,.height=2,.fps=60,.channels=2,.rate=48000};
    void *ctx=base->open(&info);
    assert(ctx);
    if (!strcmp(base->contract,"session-hooks/1")) {
        assert(base->size==sizeof(StreamingSessionHooksExV1));
        session(ctx,(const StreamingSessionHooksExV1*)base);
    } else if (!strcmp(base->contract,"controller-source/1")) {
        assert(base->capabilities & STREAMING_ROLE_V2);
        assert(base->size>=sizeof(StreamingPadSourceV2));
        controllers(ctx,(const StreamingPadSourceV2*)base);
    } else if (!strcmp(base->contract,"desktop-input/1")) {
        desktop(ctx,(const StreamingMapperV1*)base);
    } else if (!strcmp(base->contract,"video-filter/1")) {
        assert((base->capabilities & STREAMING_ROLE_V2) && base->size==sizeof(StreamingVideoLayerV2));
        video(ctx,(const StreamingVideoLayerV2*)base);
    } else {
        assert(!strcmp(base->contract,"audio-output/1"));
        int16_t pcm[480]={0};
        assert(base->audio(ctx,pcm,240)==0);
        if (base->capabilities & STREAMING_ROLE_V2) {
            StreamingAudioClockV1 r={0};
            assert(base->size==sizeof(StreamingAudioOutputV2));
            assert(((const StreamingAudioOutputV2*)base)->clock(ctx,100,&r)==1);
            assert(r.position==240 && r.time_us==100 && r.discontinuity==7);
        } else {
            assert(base->size==sizeof(*base));
        }
    }
    if (base->capabilities & STREAMING_LOCAL_FEEDBACK_SOURCE) {
        StreamingPollLocalFeedbackV1 pulse=dlsym(module,"streaming_poll_local_feedback_v1");
        StreamingLocalFeedbackV1 r={0};
        assert(pulse && pulse(ctx,100,&r)==1);
        if (base->audio) assert(r.duration_ms==25 && r.low==8 && r.high==9);
        else assert(r.duration_ms==15 && r.low==3 && r.high==4);
    }
    base->close(ctx);
    dlclose(module);
    return 0;
}
