#import "StreamingObjC.h"
#include <assert.h>
#include "fixture/slots.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static NSData *readFile(NSString *path) {
    NSData *data = [NSData dataWithContentsOfFile:path];
    assert(data);
    return data;
}

static void record(NSString *method, NSData *data) {
    assert(data);
    flockfile(stdout);
    printf("%s %zu\n", method.UTF8String, (size_t)data.length);
    if (data.length) assert(fwrite(data.bytes, 1, data.length, stdout) == data.length);
    fflush(stdout);
    funlockfile(stdout);
}

@interface Replay : NSObject<STStreamingPeer> {
    int sequence;
}
@end

@implementation Replay
- (NSData *)invokeMethod:(NSString *)method input:(NSData *)input error:(NSError **)error {
    int index;
    @synchronized (self) { index = sequence++; }
    record(method, input);
    NSData *reply = readFile([NSString stringWithFormat:@"reply%d", index]);
    if ([method isEqualToString:@"hooks.enter.wrap"]) {
        record(@"hooks.next", [STStreamingEndpoint service:@"hooks.next" input:input error:error]);
    } else if ([method isEqualToString:@"portable.prepare"]) {
        NSData *query = readFile(@"portable-service");
        if (query.length)
            record(@"portable.invoke", [STStreamingEndpoint service:@"portable.invoke" input:query error:error]);
    }
    return reply;
}
@end

int main(int argc, char **argv) {
    assert(argc > 2);
    @autoreleasepool {
        NSError *error = nil;
        const char *waitMethod = getenv("STREAMING_TEST_WAIT_METHOD");
        Replay *peer = getenv("STREAMING_TEST_NO_PEER") ? nil : [[Replay alloc] init];
        STStreamingEndpoint *endpoint = [[STStreamingEndpoint alloc]
            initWithDomain:[NSString stringWithUTF8String:argv[1]] config:readFile(@"config")
            peer:peer error:&error];
        assert(endpoint && !error);
        [peer release];
        const PeerSlot *slot;
        for (size_t i = 0; (slot = peer_slot(i)); ++i) {
            assert([endpoint unsafeBindAddress:slot->address length:slot->length owner:[Replay class]
                name:[NSString stringWithUTF8String:slot->name]
                kind:[NSString stringWithUTF8String:slot->kind] error:&error]);
        }
        const char *control = getenv("STREAMING_TEST_CONTROL_METHOD");
        NSData *ticket = [@"{\"cancellation\":true}" dataUsingEncoding:NSASCIIStringEncoding];
        const char *interactive = getenv("STREAMING_TEST_INTERACTIVE");
        for (int i = 2; interactive || i < argc; ++i) {
            if (interactive) {
                record(@"@ready", [NSData data]);
                int index = getchar();
                if (index == EOF) break;
                assert(index < argc - 2);
                i = index + 2;
            }
            NSString *method = [NSString stringWithUTF8String:argv[i]];
            NSData *input = readFile([NSString stringWithFormat:@"request%d", i - 2]);
            STStreamingEndpoint *target = endpoint;
            if (control && !strcmp(control, argv[i])) {
                target = [[STStreamingEndpoint alloc] initWithDomain:[NSString stringWithUTF8String:argv[1]]
                    config:ticket peer:nil error:&error];
                assert(target && !error);
            }
            NSData *output;
            if ([method hasPrefix:@"@share."]) {
                BOOL shared;
                @autoreleasepool {
                    NSString *name = [method substringFromIndex:@"@share.".length];
                    shared = [target share:name error:&error] != nil;
                    [error retain];
                }
                [error autorelease];
                output = shared ? [NSData data] : nil;
            } else {
                output = [target callMethod:method input:input error:&error];
            }
            if (target != endpoint) {
                NSError *closeError = nil;
                assert([target closeWithError:&closeError]);
                [target release];
            }
            if ([method isEqualToString:@"prepare_launch"]) ticket = output;
            while (!error && output.length == 0 && waitMethod && !strcmp(waitMethod, argv[i])) {
                [NSThread sleepForTimeInterval:0.001];
                output = [endpoint callMethod:method input:input error:&error];
            }
            if (error) {
                assert(!output);
                record(method, [error.localizedDescription dataUsingEncoding:NSUTF8StringEncoding]);
                NSString *code = [NSString stringWithFormat:@"%ld", (long)error.code];
                record(@"!error", [code dataUsingEncoding:NSASCIIStringEncoding]);
                error = nil;
            } else {
                record(method, output);
            }
        }
        assert([endpoint closeWithError:&error]);
        [endpoint release];
    }
    return 0;
}
