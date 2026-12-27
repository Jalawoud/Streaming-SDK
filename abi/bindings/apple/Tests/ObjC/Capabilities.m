#import "StreamingObjC.h"
#include <assert.h>

static NSData *text(NSString *value) { return [value dataUsingEncoding:NSUTF8StringEncoding]; }

#if __has_feature(objc_arc)
#define DROP(x) ((void)0)
#else
#define DROP(x) [(x) release]
#endif

@interface ScopeProbe : NSObject <STStreamingPeer, STStreamingNativeReader> {
    NSUInteger observed;
}
@end

@implementation ScopeProbe
- (void)readBorrowedAddress:(const void *)address length:(size_t)length {
    assert(address || !length);
    observed = length;
}
- (NSData *)invokeMethod:(NSString *)method input:(NSData *)input error:(NSError **)error {
    NSError *diagnostic = nil;
    assert([[STStreamingEndpoint viewBytes:@"payload" error:&diagnostic] isEqual:input]);
    assert(![STStreamingEndpoint unsafeReadView:@"payload" kind:@"wrong" reader:self error:&diagnostic]);
    observed = NSNotFound;
    assert([STStreamingEndpoint unsafeReadView:@"payload" kind:@"bytes" reader:self error:&diagnostic]);
    assert(observed == input.length);
    if ([method isEqual:@"borrow"]) {
        assert(![STStreamingEndpoint service:@"echo" input:input error:&diagnostic]);
        return input;
    }
    assert([method isEqual:@"scoped"]);
    assert(![STStreamingEndpoint service:@"missing" input:input error:&diagnostic]);
    const uint8_t bytes[] = {0, 255, 54};
    NSData *echo = [NSData dataWithBytes:bytes length:sizeof(bytes)];
    assert([[STStreamingEndpoint service:@"echo" input:echo error:&diagnostic] isEqual:echo]);
    if (input.length == 0) [NSException raise:@"PeerFailure" format:@"expected"];
    return input;
}
@end

static BOOL resourceReleased;
@interface NativeOwner : NSObject {
@public
    uint8_t storage[2];
}
@end
@implementation NativeOwner
- (void)dealloc {
    resourceReleased = YES;
#if !__has_feature(objc_arc)
    [super dealloc];
#endif
}
@end

static void testBindings(void) {
    NSError *error = nil;
    ScopeProbe *peer = [[ScopeProbe alloc] init];
    STStreamingEndpoint *bridge = [[STStreamingEndpoint alloc]
        initWithDomain:@"bridge" config:[NSData data] peer:peer error:&error];
    DROP(peer);
    assert(bridge);
    NSData *key = text(@"blob");
    const uint8_t bytes[] = {0, 255, 3};
    NSData *data = [NSData dataWithBytes:bytes length:sizeof(bytes)];
    assert(![bridge callMethod:@"resource" input:key error:&error]);
    assert([bridge bindBytes:data name:@"blob" error:&error]);
    assert(![bridge unsafeBindAddress:data.bytes length:data.length owner:data
                                  name:@"blob" kind:@"bad kind" error:&error]);
    assert([[bridge callMethod:@"resource" input:key error:&error] isEqual:text(@"3")]);
    @autoreleasepool {
        NativeOwner *owner = [[NativeOwner alloc] init];
        assert([bridge unsafeBindAddress:owner->storage length:sizeof(owner->storage) owner:owner
                                     name:@"blob" kind:@"bytes" error:&error]);
        DROP(owner);
    }
    assert(!resourceReleased);
    assert([[bridge callMethod:@"resource" input:key error:&error] isEqual:text(@"2")]);
    assert([bridge unbind:@"blob" error:&error]);
    assert(resourceReleased);
    assert(![bridge callMethod:@"resource" input:key error:&error]);
    assert([[bridge callMethod:@"borrow" input:data error:&error] isEqual:data]);
    assert(![bridge callMethod:@"scoped" input:[NSData data] error:&error]);
    assert(error.code == 2 && [error.localizedDescription isEqual:@"Peer raised an exception"]);
    assert(![STStreamingEndpoint viewBytes:@"payload" error:&error]);
    assert(![STStreamingEndpoint service:@"echo" input:data error:&error]);
    assert([[bridge callMethod:@"scoped" input:data error:&error] isEqual:data]);
    assert(![STStreamingEndpoint viewBytes:@"payload" error:&error]);
    assert(![STStreamingEndpoint service:@"echo" input:data error:&error]);
    assert([bridge closeWithError:&error]);
    assert(![bridge bindBytes:data name:@"blob" error:&error]);
    DROP(bridge);
}

static void *consumeShared(void *context) {
    @autoreleasepool {
        STStreamingShared *store = (__bridge STStreamingShared *)context;
        NSError *error = nil;
        STStreamingEndpoint *receiver = [[STStreamingEndpoint alloc]
            initWithDomain:@"bridge" config:[NSData data] services:@[store] peer:nil error:&error];
        assert(receiver);
        assert([[receiver callMethod:@"get" input:[NSData data] error:&error] isEqual:text(@"one")]);
        assert([receiver callMethod:@"set" input:text(@"two") error:&error]);
        assert([receiver closeWithError:&error]);
        DROP(receiver);
    }
    return NULL;
}

static void testSharing(void) {
    NSError *error = nil;
    STStreamingEndpoint *survivor;
    @autoreleasepool {
        STStreamingEndpoint *source = [[STStreamingEndpoint alloc]
            initWithDomain:@"bridge" config:[NSData data] peer:nil error:&error];
        assert(source);
        assert([[source callMethod:@"get" input:[NSData data] error:&error] isEqual:[NSData data]]);
        assert(![source share:@"missing" error:&error]);
        assert([source callMethod:@"set" input:text(@"one") error:&error]);
        STStreamingShared *store = [source share:@"store" error:&error];
        assert(store);
        NSMutableArray *services = [NSMutableArray arrayWithObject:store];
        for (NSUInteger i = 0; i < 65; ++i) {
            STStreamingEndpoint *root = [[STStreamingEndpoint alloc]
                initWithDomain:@"bridge" config:[NSData data] peer:nil error:&error];
            [services addObject:[root share:@"runtime" error:&error]];
            assert([root closeWithError:&error]);
            DROP(root);
        }
        assert(![[STStreamingEndpoint alloc]
            initWithDomain:@"bridge" config:[NSData data] services:services peer:nil error:&error]);
        [services removeLastObject];
        STStreamingEndpoint *full = [[STStreamingEndpoint alloc]
            initWithDomain:@"bridge" config:[NSData data] services:services peer:nil error:&error];
        assert([[full callMethod:@"get" input:[NSData data] error:&error] isEqual:text(@"one")]);
        assert([full closeWithError:&error]);
        DROP(full);
        NSArray *duplicates = @[store, store];
        assert(![[STStreamingEndpoint alloc]
            initWithDomain:@"bridge" config:[NSData data] services:duplicates peer:nil error:&error]);
        pthread_t thread;
        assert(pthread_create(&thread, NULL, consumeShared, (__bridge void *)store) == 0);
        assert(pthread_join(thread, NULL) == 0);
        assert([[source callMethod:@"get" input:[NSData data] error:&error] isEqual:text(@"two")]);
        assert([source closeWithError:&error]);
        DROP(source);
        survivor = [[STStreamingEndpoint alloc]
            initWithDomain:@"bridge" config:[NSData data] services:@[store] peer:nil error:&error];
    }
    assert([[survivor callMethod:@"get" input:[NSData data] error:&error] isEqual:text(@"two")]);
    assert([survivor closeWithError:&error]);
    DROP(survivor);
}

@interface FrameProbe : NSObject <STStreamingHook, STStreamingDownstream> {
@public
    NSUInteger submitted;
    STStreamingNext *saved;
    BOOL skip, failHook, failDownstream;
}
@end

@implementation FrameProbe
- (int32_t)present {
    ++submitted;
    if (failDownstream) [NSException raise:@"SubmitFailure" format:@"expected"];
    return -45;
}
- (int32_t)presentNext:(STStreamingNext *)next {
    if (skip) return STPresentationSkipped;
#if __has_feature(objc_arc)
    saved = next;
#else
    [saved release];
    saved = [next retain];
#endif
    if (failHook) [NSException raise:@"HookFailure" format:@"expected"];
    int32_t code = [next submit];
    assert(code == (failDownstream ? STPresentationFailed : -45));
    assert([next submit] == STPresentationUsed);
    return failDownstream ? code : STPresentationAccepted;
}
#if !__has_feature(objc_arc)
- (void)dealloc {
    [saved release];
    [super dealloc];
}
#endif
@end

static void testPresent(void) {
    FrameProbe *probe = [[FrameProbe alloc] init];
    assert([STStreamingEndpoint presentWithHook:probe downstream:probe] == STPresentationAccepted);
    assert([probe->saved submit] == STPresentationInvalid);
    probe->skip = YES;
    assert([STStreamingEndpoint presentWithHook:probe downstream:probe] == STPresentationSkipped);
    probe->skip = NO;
    probe->failHook = YES;
    assert([STStreamingEndpoint presentWithHook:probe downstream:probe] == STPresentationFailed);
    assert([probe->saved submit] == STPresentationInvalid);
    assert(probe->submitted == 1);
    probe->failHook = NO;
    probe->failDownstream = YES;
    assert([STStreamingEndpoint presentWithHook:probe downstream:probe] == STPresentationFailed);
    assert(probe->submitted == 2);
    DROP(probe);
}

void testCapabilities(void) {
    testBindings();
    testSharing();
    testPresent();
}
