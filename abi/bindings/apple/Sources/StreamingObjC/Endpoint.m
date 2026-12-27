#import "StreamingObjC.h"
#include "../CStreaming/streaming_shim.h"

// A streaming_bytes value does not retain its backing NSData.
#if __has_feature(objc_arc)
#define ST_LIVE __attribute__((objc_precise_lifetime))
#else
#define ST_LIVE
#endif

NSString * const STStreamingErrorDomain = @"com.streaming.sdk";

static streaming_bytes borrowed(NSData *data) {
    return (streaming_bytes){data.bytes, data.length};
}

static NSData *utf8(NSString *text) {
    return [text dataUsingEncoding:NSUTF8StringEncoding];
}

static NSString *decode(NSData *data) {
    NSString *text = [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding];
#if !__has_feature(objc_arc)
    [text autorelease];
#endif
    return text ?: @"";
}

static BOOL fail(NSError **error, int32_t code, NSString *message) {
    if (error) {
        *error = [NSError errorWithDomain:STStreamingErrorDomain code:code
                                 userInfo:@{NSLocalizedDescriptionKey:message}];
    }
    return NO;
}

static void receive(void *context, streaming_bytes bytes) {
    if (bytes.len) [(__bridge NSMutableData *)context appendBytes:bytes.data length:bytes.len];
}

static void retainPeer(void *context) {
#if __has_feature(objc_arc)
    CFRetain((CFTypeRef)context);
#else
    [(id)context retain];
#endif
}

static void releasePeer(void *context) {
#if __has_feature(objc_arc)
    CFRelease((CFTypeRef)context);
#else
    [(id)context release];
#endif
}

static int32_t invoke(void *context, streaming_bytes method, streaming_bytes input,
                      streaming_write write, void *writer) {
    @autoreleasepool {
        int32_t status = STREAMING_OK;
        ST_LIVE NSData *reply;
        @try {
            id<STStreamingPeer> peer = (__bridge id<STStreamingPeer>)context;
            NSString *name = decode([NSData dataWithBytes:method.data length:method.len]);
            NSData *data = [NSData dataWithBytes:input.data length:input.len];
            NSError *error = nil;
            reply = [peer invokeMethod:name input:data error:&error];
            if (!reply) {
                status = STREAMING_FAILED;
                if ([error.domain isEqualToString:STStreamingErrorDomain] &&
                    error.code != 0 && error.code >= INT32_MIN && error.code <= INT32_MAX) {
                    status = (int32_t)error.code;
                }
                reply = utf8(error.localizedDescription ?: @"Peer failed");
            }
        } @catch (NSException *exception) {
            status = STREAMING_FAILED;
            reply = utf8(@"Peer raised an exception");
        }
        write(writer, borrowed(reply));
        return status;
    }
}

@implementation STStreamingEndpoint
+ (uint32_t)abiVersion { return streaming_abi_version(); }

- (instancetype)initWithDomain:(NSString *)domain config:(NSData *)config
                          peer:(id<STStreamingPeer>)peer error:(NSError **)error {
    self = [super init];
    if (!self) return nil;
    _owner = pthread_self();
    NSMutableData *diagnostic = [NSMutableData data];
    ST_LIVE NSData *name = utf8(domain);
    ST_LIVE NSData *bytes = config;
    ST_LIVE id<STStreamingPeer> registration = peer;
    streaming_peer table = {STREAMING_ABI_V1, sizeof(streaming_peer), (__bridge void *)registration,
                            invoke, retainPeer, releasePeer};
    int32_t status = streaming_open_v1(borrowed(name), borrowed(bytes), peer ? &table : NULL,
                                       &_handle, receive, (__bridge void *)diagnostic);
    if (status != STREAMING_OK) {
        fail(error, status, decode(diagnostic));
#if !__has_feature(objc_arc)
        [self release];
#endif
        return nil;
    }
    return self;
}

- (NSData *)callMethod:(NSString *)method input:(NSData *)input error:(NSError **)error {
    if (!pthread_equal(_owner, pthread_self()) || !_handle) {
        fail(error, STREAMING_INVALID, @"Wrong endpoint thread or closed endpoint");
        return nil;
    }
    NSMutableData *output = [NSMutableData data];
    ST_LIVE NSData *name = utf8(method);
    ST_LIVE NSData *bytes = input;
    int32_t status = streaming_call_v1(_handle, borrowed(name), borrowed(bytes),
                                       receive, (__bridge void *)output);
    if (status != STREAMING_OK) {
        fail(error, status, decode(output));
        return nil;
    }
    return [NSData dataWithData:output];
}

- (BOOL)closeWithError:(NSError **)error {
    if (!pthread_equal(_owner, pthread_self())) {
        return fail(error, STREAMING_INVALID, @"Wrong endpoint thread");
    }
    if (!_handle) return YES;
    int32_t status = streaming_close_v1(_handle);
    if (status == STREAMING_OK || status == STREAMING_PANIC) _handle = NULL;
    return status == STREAMING_OK || fail(error, status, @"Could not close endpoint");
}

- (void)dealloc {
    if (_handle) [self closeWithError:NULL];
#if !__has_feature(objc_arc)
    [super dealloc];
#endif
}
@end
