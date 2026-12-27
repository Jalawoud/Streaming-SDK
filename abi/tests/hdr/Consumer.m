#import "StreamingObjC.h"
#include <assert.h>
#include <stdio.h>

static NSData *text(NSString *s) { return [s dataUsingEncoding:NSUTF8StringEncoding]; }

@interface Reader : NSObject <STStreamingPeer, STStreamingNativeReader> {
    enum { Context, Input, Output } stage;
}
@end

@implementation Reader
- (void)readBorrowedAddress:(const void *)address length:(size_t)length {
    assert(address);
    if (stage == Context) {
        assert(length == 0);
        return;
    }
    // Only run.sh's CPU fixture exposes host-accessible images.
    assert(length == 1144);
    if (stage == Input) *(unsigned char *)address = 0x34;
    else putchar(*(const unsigned char *)address);
}

- (NSData *)invokeMethod:(NSString *)method input:(NSData *)data error:(NSError **)error {
    (void)data;
    if ([method isEqual:@"hdr.authorize"]) {
        stage = Context;
        assert([STStreamingEndpoint unsafeReadView:@"context" kind:@"cuda.context" reader:self error:error]);
    } else {
        if ([method isEqual:@"hdr.produce"]) {
            stage = Input;
        } else {
            assert([method isEqual:@"hdr.output"]);
            stage = Output;
        }
        NSString *kind = stage == Input ? @"cuda.rgba8" : @"cuda.rgb10a2";
        assert([STStreamingEndpoint unsafeReadView:@"image" kind:kind reader:self error:error]);
    }
    return text(@"true");
}
@end

int main(void) {
    @autoreleasepool {
        NSError *error = nil;
        Reader *peer = [[Reader alloc] init];
        STStreamingEndpoint *ep = [[STStreamingEndpoint alloc]
            initWithDomain:@"hdr" config:[NSData data] peer:peer error:&error];
        assert(ep);
        [peer release];
        NSData *context = text(@"dev"), *frame = text(@"frame");
        assert([ep unsafeBindAddress:context.bytes length:0 owner:context
                                name:@"gpu" kind:@"cuda.context" error:&error]);
        assert([ep unsafeBindAddress:frame.bytes length:0 owner:frame
                                name:@"work" kind:@"cuda.frame" error:&error]);
        NSData *request = [NSData dataWithContentsOfFile:@"private.json"];
        assert(request);
        NSData *reply = [ep callMethod:@"open_in_current_context" input:request error:&error];
        assert([reply isEqual:text(@"{\"Ok\":{\"packed\":false,\"staging\":null}}")]);
        assert([ep unbind:@"gpu" error:&error]);
        request = [NSData dataWithContentsOfFile:@"frame.json"];
        assert(request);
        reply = [ep callMethod:@"process" input:request error:&error];
        assert([reply isEqual:text(@"{\"Ok\":{\"pending\":false}}")]);
        assert([ep closeWithError:&error]);
        [ep release];
    }
    return 0;
}
