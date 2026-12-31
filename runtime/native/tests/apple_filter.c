// Distinct no-grant video-filter-worker/1 helpers for the native Apple test.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <unistd.h>
#include <errno.h>
int main(void) {
    uint32_t n;
    char opts[65537];
    uint8_t meta[56], frame[98304];
    if (getenv("PRIVATE_MARKER") || fread(&n,4,1,stdin)!=1 || n>=sizeof(opts) ||
        fread(opts,1,n,stdin)!=n) return 1;
    opts[n]=0;
    if (!strstr(opts,OWNER) || !strstr(opts,"video-filter-worker/1") ||
        !strstr(opts,"98304")) return 2;
    // A fresh synthetic sentinel outside the worker container must be inaccessible.
    FILE *sentinel = fopen(SENTINEL, "rb");
    if (sentinel || (errno != EPERM && errno != EACCES)) return 3;
    fwrite("STFILT01",1,8,stdout);
    fflush(stdout);
    while (fread(meta,1,sizeof(meta),stdin)==sizeof(meta) &&
           fread(frame,1,sizeof(frame),stdin)==sizeof(frame)) {
#if OP==1
        frame[0]+=7;
#elif OP==2
        frame[0]*=2;
#elif OP==3
        fwrite(frame,1,100,stdout);
        return 17;
#elif OP==4
        sleep(10);
        return 18;
#endif
        if (fwrite(frame,1,sizeof(frame),stdout)!=sizeof(frame) || fflush(stdout)) return 4;
    }
    return 0;
}
