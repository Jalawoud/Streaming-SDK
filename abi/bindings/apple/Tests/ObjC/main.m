#import "StreamingObjC.h"
#include <assert.h>
#include <stdio.h>

static BOOL released;

@interface TestPeer : NSObject <STStreamingPeer>
@end
@implementation TestPeer
- (NSData *)invokeMethod:(NSString *)method input:(NSData *)input error:(NSError **)error {
    assert([method isEqualToString:@"invoke"]);
    if (!input.length) {
        *error = [NSError errorWithDomain:STStreamingErrorDomain code:2
                                 userInfo:@{NSLocalizedDescriptionKey:@"empty"}];
        return nil;
    }
    return [input subdataWithRange:NSMakeRange(1, input.length - 1)];
}
- (void)dealloc {
    released = YES;
#if !__has_feature(objc_arc)
    [super dealloc];
#endif
}
@end

static NSData *json(NSString *value) {
    return [value dataUsingEncoding:NSUTF8StringEncoding];
}

static void testSharedVectors(void) {
    NSString *path = [[[NSProcessInfo processInfo] environment] objectForKey:@"STREAMING_VECTORS"];
    if (!path) return;
    NSError *error = nil;
    NSString *vectors = [NSString stringWithContentsOfFile:path encoding:NSUTF8StringEncoding error:&error];
    assert(vectors);
    NSUInteger count = 0;
    for (NSString *row in [vectors componentsSeparatedByCharactersInSet:[NSCharacterSet newlineCharacterSet]]) {
        if (!row.length) continue;
        NSArray *fields = [row componentsSeparatedByString:@"\t"];
        assert(fields.count == 5);
        for (NSString *field in fields) {
            assert(field.length && [field canBeConvertedToEncoding:NSASCIIStringEncoding]);
        }
        STStreamingEndpoint *endpoint = [[STStreamingEndpoint alloc]
            initWithDomain:[fields objectAtIndex:0] config:json([fields objectAtIndex:1]) peer:nil error:&error];
        assert(endpoint);
        NSData *result = [endpoint callMethod:[fields objectAtIndex:2]
                                       input:json([fields objectAtIndex:3]) error:&error];
        assert([endpoint closeWithError:&error]);
        assert([result isEqual:json([fields objectAtIndex:4])]);
#if !__has_feature(objc_arc)
        [endpoint release];
#endif
        count++;
    }
    assert(count);
    printf("Objective-C passed %lu shared vectors\n", (unsigned long)count);
}

int main(int argc, char **argv) {
    @autoreleasepool {
        NSError *error = nil;
        assert([STStreamingEndpoint abiVersion] == 1);
        NSData *empty = [NSData data];
        assert(![[STStreamingEndpoint alloc] initWithDomain:@"unknown.domain" config:empty
                                                       peer:nil error:&error]);
        assert(error.code != 0);
        STStreamingEndpoint *bridge;
        @autoreleasepool {
            TestPeer *peer = [[TestPeer alloc] init];
            bridge = [[STStreamingEndpoint alloc] initWithDomain:@"bridge" config:empty
                                                            peer:peer error:&error];
#if !__has_feature(objc_arc)
            [peer release];
#endif
        }
        assert(bridge && !released);
        const uint8_t bytes[] = {0, 255, 42};
        NSData *input = [NSData dataWithBytes:bytes length:sizeof(bytes)];
        assert([[bridge callMethod:@"echo" input:input error:&error] isEqual:input]);
        assert([[bridge callMethod:@"echo" input:empty error:&error] isEqual:empty]);
        assert([[bridge callMethod:@"invoke" input:input error:&error]
                 isEqual:[input subdataWithRange:NSMakeRange(1, 2)]]);
        assert(![bridge callMethod:@"invoke" input:empty error:&error]);
        assert(error.code == 2 && [error.localizedDescription isEqualToString:@"empty"]);
        assert([bridge closeWithError:&error] && released);
        assert([bridge closeWithError:&error]);
        assert(![bridge callMethod:@"echo" input:empty error:&error]);
#if !__has_feature(objc_arc)
        [bridge release];
#endif
        if (argc == 2 && strcmp(argv[1], "--bridge-only") == 0) return 0;
        testSharedVectors();
        STStreamingEndpoint *state = [[STStreamingEndpoint alloc]
            initWithDomain:@"state" config:json(@"{}") peer:nil error:&error];
        assert(state);
        NSData *write = json(@"{\"area\":\"temporary\",\"name\":\"x\",\"data\":[0,255,42]}");
        NSData *read = json(@"{\"area\":\"temporary\",\"name\":\"x\"}");
        NSData *invalid = json(@"{\"area\":\"temporary\",\"name\":\"../x\"}");
        assert([[state callMethod:@"files.write" input:write error:&error] isEqual:json(@"null")]);
        assert(![state callMethod:@"files.read" input:invalid error:&error]);
        assert([[state callMethod:@"files.read" input:read error:&error] isEqual:json(@"[0,255,42]")]);
        assert([state closeWithError:&error]);
#if !__has_feature(objc_arc)
        [state release];
#endif
    }
    return 0;
}
