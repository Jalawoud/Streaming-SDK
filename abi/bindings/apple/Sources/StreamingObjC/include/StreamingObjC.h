#import <Foundation/Foundation.h>
#import "STStreamingCatalog.h"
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

/// Opaque thread-safe capability. Retain as long as needed for opens.
@interface STStreamingShared : NSObject {
@private
    struct streaming_shared *_service;
}
- (instancetype)init __attribute__((unavailable("use share:error:")));
@end

/// Trusted native readers must finish all access before returning.
@protocol STStreamingNativeReader <NSObject>
- (void)readBorrowedAddress:(nullable const void *)address length:(size_t)length;
@end

typedef NS_ENUM(int32_t, STPresentationStatus) {
    STPresentationAccepted = 1,
    STPresentationSkipped = 0,
    STPresentationFailed = -1,
    STPresentationInvalid = -2,
    STPresentationUsed = -3,
    STPresentationPanic = -4
};

@interface STStreamingNext : NSObject {
@private
    pthread_t _thread;
    int32_t (* _Nullable _next)(void * _Nullable);
    void * _Nullable _token;
}
- (instancetype)init __attribute__((unavailable("only supplied inside a presentation hook")));
- (int32_t)submit;
@end

@protocol STStreamingHook <NSObject>
- (int32_t)presentNext:(STStreamingNext *)next;
@end

@protocol STStreamingDownstream <NSObject>
- (int32_t)present;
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
- (nullable instancetype)initWithDomain:(NSString *)domain
                                 config:(NSData *)config
                               services:(NSArray<STStreamingShared *> *)services
                                   peer:(nullable id<STStreamingPeer>)peer
                                  error:(NSError * _Nullable * _Nullable)error;
- (nullable STStreamingShared *)share:(NSString *)name error:(NSError * _Nullable * _Nullable)error;
- (BOOL)bindBytes:(NSData *)bytes name:(NSString *)name error:(NSError * _Nullable * _Nullable)error;
/// Trusted native callers only. Owner retains the address until final release on any thread.
- (BOOL)unsafeBindAddress:(const void *)address length:(size_t)length owner:(id)owner
                     name:(NSString *)name kind:(NSString *)kind error:(NSError * _Nullable * _Nullable)error;
- (BOOL)unbind:(NSString *)name error:(NSError * _Nullable * _Nullable)error;
/// Available only inside a peer callback that grants this view or service.
+ (nullable NSData *)viewBytes:(NSString *)name error:(NSError * _Nullable * _Nullable)error;
+ (BOOL)unsafeReadView:(NSString *)name kind:(NSString *)kind
                reader:(id<STStreamingNativeReader>)reader error:(NSError * _Nullable * _Nullable)error;
+ (nullable NSData *)service:(NSString *)method input:(NSData *)input
                       error:(NSError * _Nullable * _Nullable)error;
+ (int32_t)presentWithHook:(id<STStreamingHook>)hook downstream:(id<STStreamingDownstream>)downstream;
- (nullable NSData *)callMethod:(NSString *)method
                         input:(NSData *)input
                         error:(NSError * _Nullable * _Nullable)error;
- (BOOL)closeWithError:(NSError * _Nullable * _Nullable)error;
@end

NS_ASSUME_NONNULL_END
