#import "StreamingObjC.h"
#include <assert.h>
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv) {
    assert(argc > 2);
    @autoreleasepool {
        NSError *error = nil;
        STStreamingEndpoint *endpoint = [[STStreamingEndpoint alloc]
            initWithDomain:@"portable" config:[NSData dataWithContentsOfFile:@"config"]
            peer:nil error:&error];
        assert(endpoint && !error);
        NSData *path = [NSData dataWithBytes:argv[1] length:strlen(argv[1])];
        assert([endpoint unsafeBindAddress:path.bytes length:path.length owner:path
                                     name:@"module" kind:@"portable.library" error:&error]);
        for (int i = 2; i < argc; ++i) {
            NSString *method = [NSString stringWithUTF8String:argv[i]];
            NSData *request = [NSData dataWithContentsOfFile:method];
            assert(request);
            NSData *reply = [endpoint callMethod:method input:request error:&error];
            assert(reply && fwrite(reply.bytes, 1, reply.length, stdout) == reply.length);
            if ([method isEqualToString:@"load"]) {
                assert([endpoint unbind:@"module" error:&error]);
            }
        }
        assert([endpoint closeWithError:&error]);
        [endpoint release];
    }
    return 0;
}
