#if __has_include(<CStreamingPortable/CStreamingPortable.h>)
#import <CStreamingPortable/CStreamingPortable.h>
#else
#import "StreamingPortableObjC.h"
#endif
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>

#define CHECK(test) do { \
    if (!(test)) { fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #test); abort(); } \
} while (0)

static void *wrongThread(void *arg) {
    @autoreleasepool {
        VSPlane *plane = (__bridge VSPlane *)arg;
        CHECK(![plane withBytes:^(const uint8_t *bytes, NSUInteger count) {
            (void)bytes;
            (void)count;
            abort();
        }]);
    }
    return NULL;
}

static void embedded(void) {
    NSMutableData *data = [NSMutableData dataWithLength:16];
    ((uint8_t *)data.mutableBytes)[0] = 17;
    __block VSMedia *expired;
    __block NSUInteger calls = 0, warnings = 0;
    VSObserver observer = ^VSResult *(VSStream *stream, VSMedia *media) {
        CHECK(stream.generation == 9);
        ++calls;
        expired = media;
        VSPlane *plane = media.planes.firstObject;
        if (media.storage == VSStorageCPU) {
            CHECK([plane withBytes:^(const uint8_t *bytes, NSUInteger count) {
                CHECK(bytes == data.bytes && bytes[0] == 17 && count == data.length);
            }]);
            if (media.kind == VSMediaRawVideo) {
                CHECK(media.width == 2 && media.height == 2 && media.format == VSPixelBGRA8);
                CHECK(plane.stride == 8 && plane.size == 16);
                pthread_t worker;
                CHECK(pthread_create(&worker, NULL, wrongThread, (__bridge void *)plane) == 0);
                CHECK(pthread_join(worker, NULL) == 0);
                return [VSResult degraded:nil reason:@"Analysis skipped" effect:@"Frame retained" auditID:@200];
            }
            if (media.kind == VSMediaCodedVideo) {
                CHECK(media.sequence == UINT64_MAX && media.timestampNS == UINT64_MAX - 1);
                CHECK(media.format == VSCodecHEVC && media.flags == (VSVideoKeyframe | VSVideoAfterInvalidation));
            } else {
                CHECK(media.kind == VSMediaOpus);
                if (media.sequence == 2) @throw [NSException exceptionWithName:@"media" reason:@"private" userInfo:nil];
            }
        } else if (media.storage == VSStorageDMABuf) {
            CHECK(media.modifier == UINT64_MAX && plane.offset == 128 && plane.stride == 8);
            // Descriptor-only check. No real DMA-BUF access occurs here.
            CHECK([plane withHandle:^(uint64_t handle, int32_t fence) {
                CHECK(handle == 9 && fence == 10);
            }]);
#if defined(__APPLE__)
        } else if (media.storage == VSStorageCVPixelBuffer) {
            CHECK(media.width == 2 && media.height == 2 && media.format == VSPixelBGRA8);
            CHECK([media withPixelBuffer:^(CVPixelBufferRef buffer) {
                CHECK((uintptr_t)buffer == media.sequence);
                CHECK(CVPixelBufferLockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess);
                CHECK(((const uint8_t *)CVPixelBufferGetBaseAddress(buffer))[0] == 42);
                CHECK(CVPixelBufferUnlockBaseAddress(buffer, kCVPixelBufferLock_ReadOnly) == kCVReturnSuccess);
            }]);
#endif
        } else {
            abort();
        }
        return [VSResult fulfilled:nil];
    };
    VSLogger sink = ^(VSOperation operation, VSResult *warning) {
        ++warnings;
        CHECK(operation == VSOperationObserve && !warning.value);
        CHECK(warning.reason.length && warning.effect.length);
        if (warnings == 1) CHECK([warning.auditID isEqual:@200]);
        @throw [NSException exceptionWithName:@"dropped" reason:@"private" userInfo:nil];
    };
    VSPlugin *plugin = [[VSPlugin alloc] initWithPrepare:nil event:nil invoke:nil observe:observer cleanup:nil];
    VSHost *host = [[VSHost alloc] initWithPlugin:plugin services:nil logger:sink error:NULL];
    CHECK(host && host.capabilities == VSCapabilityObserve);
    VSStream *stream = [VSStream new];
    stream.generation = 9;
    VSMedia *raw = [VSMedia rawVideo:@[[VSPlane bytes:data stride:8]] storage:VSStorageCPU
                               width:2 height:2 format:VSPixelBGRA8 modifier:0];
    VSResult *result = [host observe:raw stream:stream];
    CHECK(result.action == VSActionDegraded && [result.auditID isEqual:@200]);
    CHECK(warnings == 1 && calls == 1);
    CHECK(![expired.planes.firstObject withBytes:^(const uint8_t *b, NSUInteger n) {
        (void)b;
        (void)n;
        abort();
    }]);
    CHECK([host observe:expired stream:stream].status == VSStatusInvalid);
    VSMedia *bad = [VSMedia rawVideo:@[[VSPlane bytes:data stride:7]] storage:VSStorageCPU
                               width:2 height:2 format:VSPixelBGRA8 modifier:0];
    CHECK([host observe:bad stream:stream].status == VSStatusInvalid && calls == 1);
    VSMedia *video = [VSMedia codedVideo:data codec:VSCodecHEVC flags:VSVideoKeyframe | VSVideoAfterInvalidation];
    video.sequence = UINT64_MAX;
    video.timestampNS = UINT64_MAX - 1;
    CHECK([host observe:video stream:stream].action == VSActionFulfilled);
    VSMedia *opus = [VSMedia opus:data];
    opus.sequence = 2;
    CHECK([host observe:opus stream:stream].status == VSStatusFailed);
    CHECK(![expired.planes.firstObject withBytes:^(const uint8_t *b, NSUInteger n) {
        (void)b;
        (void)n;
        abort();
    }]);
    opus.sequence = 3;
    CHECK([host observe:opus stream:stream].status == VSStatusOK);
    CHECK(calls == 4 && warnings == 4);
    VSPlane *empty = [VSPlane bytes:[NSData data] stride:8];
    VSMedia *wrongStorage = [VSMedia rawVideo:@[empty] storage:VSStorageDMABuf
                                         width:2 height:2 format:0x34325241 modifier:0];
    CHECK([host observe:wrongStorage stream:stream].status == VSStatusInvalid);
    VSPlane *native = [VSPlane handle:0 offset:0 stride:8 acquireFence:-1];
    wrongStorage = [VSMedia rawVideo:@[native] storage:VSStorageCPU
                              width:2 height:2 format:VSPixelBGRA8 modifier:0];
    CHECK([host observe:wrongStorage stream:stream].status == VSStatusInvalid);
    CHECK(calls == 4 && warnings == 6);
    VSPlane *plane = [VSPlane handle:9 offset:128 stride:8 acquireFence:10];
    VSMedia *dma = [VSMedia rawVideo:@[plane] storage:VSStorageDMABuf
                               width:2 height:2 format:0x34325241 modifier:UINT64_MAX];
    CHECK([host observe:dma stream:stream].status == VSStatusOK);
    CHECK(![expired.planes.firstObject withHandle:^(uint64_t h, int32_t f) {
        (void)h;
        (void)f;
        abort();
    }]);
#if defined(__APPLE__)
    CVPixelBufferRef buffer = NULL;
    CHECK(CVPixelBufferCreate(NULL, 2, 2, kCVPixelFormatType_32BGRA, NULL, &buffer) == kCVReturnSuccess);
    CHECK(CVPixelBufferLockBaseAddress(buffer, 0) == kCVReturnSuccess);
    ((uint8_t *)CVPixelBufferGetBaseAddress(buffer))[0] = 42;
    CHECK(CVPixelBufferUnlockBaseAddress(buffer, 0) == kCVReturnSuccess);
    VSMedia *surface = [VSMedia pixelBuffer:buffer];
    surface.sequence = (uintptr_t)buffer;
    CVPixelBufferRelease(buffer); // Host wrapper keeps it alive until delivery.
    CHECK([host observe:surface stream:stream].status == VSStatusOK);
    CHECK(![expired withPixelBuffer:^(CVPixelBufferRef pixel) { (void)pixel; abort(); }]);
#endif
    CHECK(![host close].error);
}

static void dynamic(NSString *path) {
    VSHost *host = [[VSHost alloc] initWithPluginURL:[NSURL fileURLWithPath:path] services:nil error:NULL];
    CHECK(host && host.capabilities == (VSCapabilityObserve | VSCapabilityInvoke));
    VSStream *stream = [VSStream new];
    VSMedia *opus = [VSMedia opus:[NSData dataWithBytes:"abc" length:3]];
    VSResult *first = [host observe:opus stream:stream];
    CHECK(first.action == VSActionDegraded && [first.auditID isEqual:@1003]);
    CHECK([host observe:opus stream:stream].action == VSActionFulfilled);
    VSRequest *request = [[VSRequest alloc] initWithInterface:@"example.media" major:1
                                                 operation:@"count" data:[NSData data]];
    const uint8_t expected[8] = {2};
    CHECK([[host invoke:request].value isEqual:[NSData dataWithBytes:expected length:sizeof expected]]);
    CHECK(![host close].error);
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        CHECK(argc == 2);
        embedded();
        dynamic([NSString stringWithUTF8String:argv[1]]);
        puts("Objective-C scoped media checks passed");
    }
}
