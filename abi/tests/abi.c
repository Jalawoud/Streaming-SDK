#include "streaming_sdk.h"
#ifndef _WIN32
#include <pthread.h>
#endif
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static streaming_bytes span(const char *s) {
    return (streaming_bytes){(const uint8_t *)s, strlen(s)};
}
static streaming_bytes payload(char *text) {
    if (!strcmp(text, "@empty")) return span("");
    if (strncmp(text, "@hex:", 5)) return span(text);
    size_t len = strlen(text + 5);
    assert(len && !(len % 2));
    for (size_t i = 0; i < len; i += 2) {
        const char *digits = "0123456789abcdef";
        const char *hi = strchr(digits, text[5+i]);
        const char *lo = strchr(digits, text[6+i]);
        assert(hi && lo);
        text[i/2] = (char)((hi-digits)*16 + (lo-digits));
    }
    return (streaming_bytes){(const uint8_t *)text, len/2};
}
static void compare(void *ctx, streaming_bytes reply) {
    streaming_bytes *wanted = ctx;
    assert(wanted->data && reply.len == wanted->len);
    assert(!reply.len || !memcmp(wanted->data, reply.data, reply.len));
    wanted->data = NULL;
}
static void expect(void *context, streaming_bytes result) {
    const char **expected = context;
    assert(*expected && strlen(*expected) == result.len);
    assert(!memcmp(*expected, result.data, result.len));
    *expected = NULL;
}
static void diagnostic(void *ctx, streaming_bytes b) {
    (void)ctx;
    assert(b.data && b.len);
}
static int refs, writes;
static streaming_endpoint *handle;
static void retain(void *ctx) { ++*(int *)ctx; }
static void release(void *ctx) { --*(int *)ctx; }
static int32_t callback(void *ctx, streaming_bytes name, streaming_bytes input,
                        streaming_write writer, void *out) {
    assert(ctx == &refs && refs == 1 && name.len == 6);
    assert(streaming_close_v1(handle) == STREAMING_BUSY);
    assert(streaming_call_v1(handle, name, input, diagnostic, NULL) == STREAMING_BUSY);
    for (int i=0; i<writes; i++) writer(out, input);
    return STREAMING_OK;
}
#ifndef _WIN32
static void *on_other_thread(void *context) {
    streaming_endpoint *endpoint = context;
    streaming_shared *store = NULL;
    assert(streaming_call_v1(endpoint, span("set"), span("x"), diagnostic, NULL) == STREAMING_INVALID);
    assert(streaming_share_v1(endpoint, span("store"), &store, diagnostic, NULL) == STREAMING_INVALID);
    assert(store == NULL);
    assert(streaming_bind_v1(endpoint, span("test"), NULL, diagnostic, NULL) == STREAMING_INVALID);
    assert(streaming_close_v1(endpoint) == STREAMING_INVALID);
    return NULL;
}
#endif
int main(void) {
    assert(streaming_abi_version() == STREAMING_ABI_V1);
    streaming_peer peer = {1, 8, &refs, callback, retain, release};
    assert(streaming_open_v1(span(STREAMING_DOMAIN_BRIDGE),span(""),&peer,&handle,diagnostic,NULL)==STREAMING_INVALID);
    assert(!handle && !refs);
    peer.size = sizeof(peer);
    assert(streaming_open_v1(span("missing"),span(""),&peer,&handle,diagnostic,NULL)==STREAMING_UNSUPPORTED);
    assert(!handle && !refs);
    assert(!streaming_open_v1(span("bridge"),span(""),&peer,&handle,diagnostic,NULL));
    assert(streaming_call_v1(handle,span("echo"),(streaming_bytes){NULL,1},diagnostic,NULL)==STREAMING_INVALID);
#ifndef _WIN32
    pthread_t thread;
    assert(!pthread_create(&thread, NULL, on_other_thread, handle));
    assert(!pthread_join(thread, NULL));
    assert(refs == 1);
#endif
    for (writes=0; writes<=2; writes+=2)
        assert(streaming_call_v1(handle,span("invoke"),span("abc"),diagnostic,NULL)==STREAMING_FAILED);
    writes=1;
    const char *s="abc";
    assert(!streaming_call_v1(handle,span("invoke"),span(s),expect,&s));
    assert(!s && !streaming_close_v1(handle) && !refs);

    const char *vectors = getenv("STREAMING_VECTORS");
    FILE *file=fopen(vectors ? vectors : "tests/vectors.tsv","r");
    assert(file);
    char line[8192];
    int count=0;
    while (fgets(line,sizeof(line),file)) {
        line[strcspn(line,"\r\n")]=0;
        if (!*line) continue;
        char *domain=strtok(line,"\t");
        char *config=strtok(NULL,"\t");
        char *method=strtok(NULL,"\t");
        char *input=strtok(NULL,"\t");
        char *expected=strtok(NULL,"\t");
        assert(expected && !strtok(NULL,"\t"));
        assert(!streaming_open_v1(span(domain),span(config),NULL,&handle,diagnostic,NULL));
        streaming_bytes wanted = payload(expected);
        assert(!streaming_call_v1(handle,span(method),payload(input),compare,&wanted));
        assert(!wanted.data && !streaming_close_v1(handle));
        count++;
    }
    assert(count && !ferror(file));
    fclose(file);
    printf("C ABI and %d shared cases passed\n",count);
}
