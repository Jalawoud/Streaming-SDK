#import <Foundation/Foundation.h>
#include <pthread.h>
#include <stdint.h>

NS_ASSUME_NONNULL_BEGIN

FOUNDATION_EXPORT NSString * const STStreamingErrorDomain;

/// Methods may run concurrently on SDK threads. A failure returns nil and an error.
@protocol STStreamingPeer <NSObject>
- (nullable NSData *)invokeMethod:(NSString *)method
                            input:(NSData *)input
                            error:(NSError * _Nullable * _Nullable)error;
@end

/// Use and close on the opening thread. Empty config selects the default configuration.
@interface STStreamingEndpoint : NSObject {
@private
    struct streaming_endpoint *_handle;
    pthread_t _owner;
}
+ (uint32_t)abiVersion;
- (instancetype)init __attribute__((unavailable("use initWithDomain:config:peer:error:")));
- (nullable instancetype)initWithDomain:(NSString *)domain
                                 config:(NSData *)config
                                   peer:(nullable id<STStreamingPeer>)peer
                                  error:(NSError * _Nullable * _Nullable)error;
- (nullable NSData *)callMethod:(NSString *)method
                         input:(NSData *)input
                         error:(NSError * _Nullable * _Nullable)error;
- (BOOL)closeWithError:(NSError * _Nullable * _Nullable)error;
@end

NS_ASSUME_NONNULL_END
