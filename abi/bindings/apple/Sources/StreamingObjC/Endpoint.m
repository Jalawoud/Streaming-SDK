#import "StreamingObjC.h"
#include "../CStreaming/streaming_shim.h"

// A streaming_bytes value does not retain its backing NSData.
#if __has_feature(objc_arc)
#define ST_LIVE __attribute__((objc_precise_lifetime))
#else
#define ST_LIVE
#endif

_Static_assert(STPresentationAccepted == STREAMING_PRESENT_ACCEPTED &&
               STPresentationSkipped == STREAMING_PRESENT_SKIPPED &&
               STPresentationFailed == STREAMING_PRESENT_FAILED &&
               STPresentationInvalid == STREAMING_PRESENT_INVALID &&
               STPresentationUsed == STREAMING_PRESENT_USED &&
               STPresentationPanic == STREAMING_PRESENT_PANIC,
               "Objective-C presentation status must match the C ABI");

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
        streaming_bytes result;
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
            result = borrowed(reply);
        } @catch (...) {
            static const uint8_t message[] = "Peer raised an exception";
            status = STREAMING_FAILED;
            result = (streaming_bytes){message, sizeof(message) - 1};
        }
        write(writer, result);
        return status;
    }
}

@interface STStreamingShared ()
- (instancetype)initWithHandle:(streaming_shared *)service;
- (streaming_shared *)service;
@end

@implementation STStreamingShared
- (instancetype)initWithHandle:(streaming_shared *)service {
    self = [super init];
    if (self) _service = service;
    return self;
}
- (streaming_shared *)service { return _service; }
- (void)dealloc {
    if (_service) streaming_release_shared_v1(_service);
#if !__has_feature(objc_arc)
    [super dealloc];
#endif
}
@end

@interface STStreamingNext ()
- (instancetype)initWithNext:(streaming_present_next)next token:(void *)token;
- (void)invalidate;
@end

@implementation STStreamingNext
- (instancetype)initWithNext:(streaming_present_next)next token:(void *)token {
    self = [super init];
    if (self) {
        _thread = pthread_self();
        _next = next;
        _token = token;
    }
    return self;
}
- (int32_t)submit {
    if (!pthread_equal(_thread, pthread_self()) || !_next) return STREAMING_PRESENT_INVALID;
    return _next(_token);
}
- (void)invalidate {
    _next = NULL;
    _token = NULL;
}
@end

static int32_t presentHook(void *context, streaming_present_next next, void *token) {
    STStreamingNext *continuation = [[STStreamingNext alloc] initWithNext:next token:token];
    @try {
        return [(__bridge id<STStreamingHook>)context presentNext:continuation];
    } @catch (...) {
        return STREAMING_PRESENT_FAILED;
    } @finally {
        [continuation invalidate];
#if !__has_feature(objc_arc)
        [continuation release];
#endif
    }
}

static int32_t presentDownstream(void *context) {
    @try {
        return [(__bridge id<STStreamingDownstream>)context present];
    } @catch (...) {
        return STREAMING_PRESENT_FAILED;
    }
}

static BOOL findView(NSString *name, NSString *kind, streaming_view *view, NSError **error) {
    ST_LIVE NSData *key = utf8(name);
    ST_LIVE NSData *type = utf8(kind);
    int32_t status = streaming_view_v1(borrowed(key), borrowed(type), view);
    return status == STREAMING_OK || fail(error, status, @"Unavailable borrowed view");
}

@implementation STStreamingEndpoint
+ (uint32_t)abiVersion { return streaming_abi_version(); }

- (instancetype)initWithDomain:(NSString *)domain config:(NSData *)config
                          peer:(id<STStreamingPeer>)peer error:(NSError **)error {
    return [self initWithDomain:domain config:config services:@[] peer:peer error:error];
}

- (instancetype)initWithDomain:(NSString *)domain config:(NSData *)config
                      services:(NSArray<STStreamingShared *> *)services
                          peer:(id<STStreamingPeer>)peer error:(NSError **)error {
    self = [super init];
    if (!self) return nil;
    if (streaming_abi_version() != STREAMING_ABI_V1) {
        fail(error, STREAMING_UNSUPPORTED, @"incompatible SDK ABI");
#if !__has_feature(objc_arc)
        [self release];
#endif
        return nil;
    }
    _owner = pthread_self();
    NSMutableData *diagnostic = [NSMutableData data];
    ST_LIVE NSData *name = utf8(domain);
    ST_LIVE NSData *bytes = config;
    ST_LIVE id<STStreamingPeer> registration = peer;
    streaming_peer table = {STREAMING_ABI_V1, sizeof(streaming_peer), (__bridge void *)registration,
                            invoke, retainPeer, releasePeer};
    ST_LIVE NSArray *pins = [NSArray arrayWithArray:services];
    const streaming_shared *handles[65];
    NSUInteger count = pins.count;
    if (count > sizeof(handles) / sizeof(handles[0])) {
        fail(error, STREAMING_INVALID, @"Too many services");
#if !__has_feature(objc_arc)
        [self release];
#endif
        return nil;
    }
    for (NSUInteger i = 0; i < count; ++i) {
        STStreamingShared *item = [pins objectAtIndex:i];
        handles[i] = [item isMemberOfClass:[STStreamingShared class]] ? [item service] : NULL;
    }
    int32_t status = count
        ? streaming_open_shared_v1(borrowed(name), borrowed(bytes), peer ? &table : NULL, handles,
                                   count, &_handle, receive, (__bridge void *)diagnostic)
        : streaming_open_v1(borrowed(name), borrowed(bytes), peer ? &table : NULL,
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

- (BOOL)checkHandle:(NSError **)error {
    if (!pthread_equal(_owner, pthread_self()) || !_handle) {
        return fail(error, STREAMING_INVALID, @"Wrong endpoint thread or closed endpoint");
    }
    return YES;
}

- (STStreamingShared *)share:(NSString *)name error:(NSError **)error {
    if (![self checkHandle:error]) return nil;
    ST_LIVE NSData *key = utf8(name);
    NSMutableData *diagnostic = [NSMutableData data];
    streaming_shared *service = NULL;
    int32_t status = streaming_share_v1(_handle, borrowed(key), &service, receive,
                                        (__bridge void *)diagnostic);
    if (status != STREAMING_OK) {
        fail(error, status, decode(diagnostic));
        return nil;
    }
    STStreamingShared *result = [[STStreamingShared alloc] initWithHandle:service];
    if (!result) streaming_release_shared_v1(service);
#if !__has_feature(objc_arc)
    [result autorelease];
#endif
    return result;
}

- (BOOL)bindResource:(const streaming_resource *)resource name:(NSString *)name error:(NSError **)error {
    if (![self checkHandle:error]) return NO;
    ST_LIVE NSData *key = utf8(name);
    NSMutableData *diagnostic = [NSMutableData data];
    int32_t status = streaming_bind_v1(_handle, borrowed(key), resource, receive,
                                       (__bridge void *)diagnostic);
    return status == STREAMING_OK || fail(error, status, decode(diagnostic));
}

- (BOOL)unsafeBindAddress:(const void *)address length:(size_t)length owner:(id)owner
                     name:(NSString *)name kind:(NSString *)kind error:(NSError **)error {
    if (!owner || !address) return fail(error, STREAMING_INVALID, @"Missing owner or address");
    ST_LIVE id pin = owner;
    ST_LIVE NSData *type = utf8(kind);
    streaming_resource resource = {STREAMING_ABI_V1, sizeof(streaming_resource), borrowed(type),
                                   address, length, (__bridge void *)pin, retainPeer, releasePeer};
    return [self bindResource:&resource name:name error:error];
}

- (BOOL)bindBytes:(NSData *)bytes name:(NSString *)name error:(NSError **)error {
    // Guarantee a stable, non-null address even for an empty byte span.
    ST_LIVE NSData *storage = [NSData dataWithBytes:bytes.length ? bytes.bytes : ""
                                             length:bytes.length ?: 1];
    return [self unsafeBindAddress:storage.bytes length:bytes.length owner:storage
                              name:name kind:@"bytes" error:error];
}

- (BOOL)unbind:(NSString *)name error:(NSError **)error {
    return [self bindResource:NULL name:name error:error];
}

+ (NSData *)viewBytes:(NSString *)name error:(NSError **)error {
    streaming_view view;
    if (!findView(name, @"bytes", &view, error)) return nil;
    return [NSData dataWithBytes:view.address length:view.len];
}

+ (BOOL)unsafeReadView:(NSString *)name kind:(NSString *)kind
                reader:(id<STStreamingNativeReader>)reader error:(NSError **)error {
    streaming_view view;
    if (!findView(name, kind, &view, error)) return NO;
    [reader readBorrowedAddress:view.address length:view.len];
    return YES;
}

+ (NSData *)service:(NSString *)method input:(NSData *)input error:(NSError **)error {
    ST_LIVE NSData *key = utf8(method);
    ST_LIVE NSData *bytes = input;
    NSMutableData *output = [NSMutableData data];
    int32_t status = streaming_service_v1(borrowed(key), borrowed(bytes), receive,
                                          (__bridge void *)output);
    if (status != STREAMING_OK) {
        fail(error, status, decode(output));
        return nil;
    }
    return [NSData dataWithData:output];
}

+ (int32_t)presentWithHook:(id<STStreamingHook>)hook downstream:(id<STStreamingDownstream>)downstream {
    if (!hook || !downstream) return STREAMING_PRESENT_INVALID;
    ST_LIVE id<STStreamingHook> callback = hook;
    ST_LIVE id<STStreamingDownstream> target = downstream;
    return streaming_present_v1(presentHook, (__bridge void *)callback,
                                presentDownstream, (__bridge void *)target);
}

- (NSData *)callMethod:(NSString *)method input:(NSData *)input error:(NSError **)error {
    if (![self checkHandle:error]) return nil;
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
