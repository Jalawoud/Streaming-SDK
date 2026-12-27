#import "StreamingObjC.h"
#include <assert.h>
#include <stdio.h>

static NSData *readFile(NSString *path) {
    NSData *data = [NSData dataWithContentsOfFile:path];
    assert(data);
    return data;
}

static void record(NSString *method, NSData *data) {
    assert(data);
    printf("%s %zu\n", method.UTF8String, (size_t)data.length);
    if (data.length) assert(fwrite(data.bytes, 1, data.length, stdout) == data.length);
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
    }
    return reply;
}
@end

int main(int argc, char **argv) {
    assert(argc > 2);
    @autoreleasepool {
        NSError *error = nil;
        Replay *peer = [[Replay alloc] init];
        STStreamingEndpoint *endpoint = [[STStreamingEndpoint alloc]
            initWithDomain:[NSString stringWithUTF8String:argv[1]] config:readFile(@"config")
            peer:peer error:&error];
        assert(endpoint && !error);
        [peer release];
        for (int i = 2; i < argc; ++i) {
            NSString *method = [NSString stringWithUTF8String:argv[i]];
            NSData *input = readFile([NSString stringWithFormat:@"request%d", i - 2]);
            record(method, [endpoint callMethod:method input:input error:&error]);
        }
        assert([endpoint closeWithError:&error]);
        [endpoint release];
    }
    return 0;
}
