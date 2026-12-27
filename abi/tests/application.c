#define _POSIX_C_SOURCE 200809L
#include "streaming_resources.h"
#include <assert.h>
#include <pthread.h>
#include <stdbool.h>
#include <string.h>
#define BYTES(x) ((streaming_bytes){(const uint8_t *)(x), strlen(x)})
#define APP "{\"app_id\":8}"
static pthread_barrier_t rendezvous;
static char ticket[512];
static int pins,cleanup;
static bool matches(streaming_bytes v,const char *s) { return v.len==strlen(s) && memcmp(v.data,s,v.len)==0; }
static void record(void *c,streaming_bytes v){ (void)c; assert(v.len<sizeof ticket); memcpy(ticket,v.data,v.len); ticket[v.len]='\0'; }
static void expect(void *expected,streaming_bytes v){ assert(expected && matches(v,expected)); }
static void retain(void *c){(void)c; ++pins;}
static void release(void *c){(void)c; --pins;}
static int32_t invoke(void *c,streaming_bytes op,streaming_bytes input,streaming_write w,void *wr) {
    (void)c; (void)input;
    if(matches(op,"application.launch")){
        assert(streaming_service_v1(BYTES("is_cancelled"),BYTES("{}"),expect,"false")==STREAMING_OK);
        pthread_barrier_wait(&rendezvous);
        pthread_barrier_wait(&rendezvous);
        assert(streaming_service_v1(BYTES("is_cancelled"),BYTES("{}"),expect,"true")==STREAMING_OK);
        w(wr,BYTES("{\"result\":{\"Ok\":null},\"decision\":{\"disposition\":\"Fulfilled\"}}"));
    } else {
        assert(matches(op,"application.cleanup"));
        ++cleanup; w(wr,BYTES("null"));
    }
    return STREAMING_OK;
}
static void *supervise(void *c) {
    (void)c;
    streaming_endpoint *ep=NULL;
    assert(streaming_open_v1(BYTES("application"),BYTES(ticket),NULL,&ep,expect,NULL)==0);
    pthread_barrier_wait(&rendezvous);
    assert(streaming_call_v1(ep,BYTES("stop"),BYTES("{}"),expect,"true")==0);
    pthread_barrier_wait(&rendezvous);
    assert(streaming_close_v1(ep)==0);
    return NULL;
}
int main(void) {
    streaming_endpoint *ep=NULL;
    streaming_peer p={1,sizeof(p),NULL,invoke,retain,release};
    assert(streaming_open_v1(BYTES("application"),BYTES("{}"),&p,&ep,expect,NULL)==0);
    assert(streaming_call_v1(ep,BYTES("prepare_launch"),BYTES(APP),record,NULL)==0);
    pthread_t thread;
    assert(!pthread_barrier_init(&rendezvous,NULL,2));
    assert(!pthread_create(&thread,NULL,supervise,NULL));
    assert(streaming_call_v1(ep,BYTES("launch"),BYTES(APP),expect,"application launch cancelled during provider entry")==STREAMING_FAILED);
    assert(!pthread_join(thread,NULL));
    assert(!pthread_barrier_destroy(&rendezvous));
    assert(streaming_close_v1(ep)==0);
    assert(cleanup==1 && !pins);
}
