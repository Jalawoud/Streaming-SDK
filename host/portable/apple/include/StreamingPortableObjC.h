#ifndef STREAMING_PORTABLE_OBJC_H
#define STREAMING_PORTABLE_OBJC_H

#import <Foundation/Foundation.h>
#if defined(__APPLE__)
#import <CoreVideo/CVPixelBuffer.h>
#import <dispatch/dispatch.h>
#endif
#if __has_include(<CStreamingPortable/streaming_portable.h>)
#import <CStreamingPortable/streaming_portable.h>
#else
#import "streaming_portable.h"
#endif

NS_ASSUME_NONNULL_BEGIN

FOUNDATION_EXPORT NSString *const VSErrorDomain;

typedef NS_ENUM(int32_t, VSStatus) {
    VSStatusOK = VS_OK,
    VSStatusInvalid = VS_INVALID,
    VSStatusIncompatible = VS_INCOMPATIBLE,
    VSStatusUnavailable = VS_UNAVAILABLE,
    VSStatusUnsupported = VS_UNSUPPORTED,
    VSStatusFailed = VS_FAILED,
    VSStatusContract = VS_CONTRACT,
    VSStatusBusy = VS_BUSY,
    VSStatusLimit = VS_LIMIT,
    VSStatusDenied = VS_DENIED
};

typedef NS_ENUM(uint32_t, VSAction) {
    VSActionPending = VS_PENDING,
    VSActionFulfilled = VS_FULFILLED,
    VSActionFallback = VS_FALLBACK,
    VSActionDegraded = VS_DEGRADED,
    VSActionFailure = VS_FAILURE
};

typedef NS_ENUM(uint32_t, VSCodec) {
    VSCodecH264 = VS_H264,
    VSCodecHEVC = VS_HEVC,
    VSCodecAV1 = VS_AV1,
    VSCodecPyroWave = VS_PYROWAVE
};

typedef NS_ENUM(uint32_t, VSPhase) {
    VSPhasePreparing = VS_PREPARING,
    VSPhaseActivated = VS_ACTIVATED,
    VSPhaseConnected = VS_CONNECTED,
    VSPhasePaused = VS_PAUSED,
    VSPhaseAborted = VS_ABORTED,
    VSPhaseEnded = VS_ENDED,
    VSPhaseAppStarting = VS_APP_STARTING,
    VSPhaseAppRunning = VS_APP_RUNNING,
    VSPhaseAppLaunchFailed = VS_APP_LAUNCH_FAILED,
    VSPhaseAppStatusUnavailable = VS_APP_STATUS_UNAVAILABLE,
    VSPhaseAppExited = VS_APP_EXITED,
    VSPhaseAppUnsuccessfulExit = VS_APP_UNSUCCESSFUL_EXIT,
    VSPhaseAppRetiring = VS_APP_RETIRING
};

typedef NS_OPTIONS(uint32_t, VSCapabilities) {
    VSCapabilityPrepare = VS_CAP_PREPARE,
    VSCapabilityEvent = VS_CAP_EVENT,
    VSCapabilityInvoke = VS_CAP_INVOKE,
    VSCapabilityObserve = VS_CAP_OBSERVE
};

typedef NS_ENUM(uint32_t, VSMediaKind) {
    VSMediaRawVideo = VS_RAW_VIDEO,
    VSMediaCodedVideo = VS_CODED_VIDEO,
    VSMediaOpus = VS_OPUS
};

typedef NS_ENUM(uint32_t, VSStorage) {
    VSStorageCPU = VS_CPU,
    VSStorageDMABuf = VS_DMABUF,
    VSStorageD3D11 = VS_D3D11,
    VSStorageCVPixelBuffer = VS_CV_PIXEL_BUFFER,
    VSStorageAHardwareBuffer = VS_AHARDWAREBUFFER
};

typedef NS_OPTIONS(uint32_t, VSVideoFlags) {
    VSVideoKeyframe = VS_KEYFRAME,
    VSVideoAfterInvalidation = VS_AFTER_INVALIDATION
};

typedef NS_ENUM(uint32_t, VSPixelFormat) {
    VSPixelRGBA8 = VS_RGBA8,
    VSPixelBGRA8 = VS_BGRA8,
    VSPixelRGB10A2 = VS_RGB10A2,
    VSPixelBGR10A2 = VS_BGR10A2,
    VSPixelRGBA16Float = VS_RGBA16_FLOAT,
    VSPixelNV12 = VS_NV12,
    VSPixelP010 = VS_P010,
    VSPixelI420 = VS_I420,
    VSPixelI444 = VS_I444,
    VSPixelI420P10 = VS_I420P10,
    VSPixelI444P10 = VS_I444P10
};

/// Each callback receives a snapshot it may keep. Defaults are H.264, 8-bit, 4:2:0.
@interface VSStream : NSObject
@property(nonatomic) uint64_t sessionID;
@property(nonatomic) uint64_t generation;
@property(nonatomic) uint64_t bitrateBps;
@property(nonatomic) uint32_t appID;
@property(nonatomic) uint32_t width;
@property(nonatomic) uint32_t height;
@property(nonatomic) uint32_t fps;
@property(nonatomic) VSCodec codec;
@property(nonatomic) uint32_t bitDepth;
@property(nonatomic) uint32_t chroma;
@property(nonatomic) uint32_t audioDurationMs;
@property(nonatomic) BOOL resuming;
@property(nonatomic) BOOL hdrRequested;
@property(nonatomic) BOOL audio;
@property(nonatomic) BOOL controller;
@property(nonatomic) BOOL hapticsPCM;
@end

/// nil leaves the host's preference unchanged. @0 and @NO are explicit choices.
@interface VSPlan : NSObject
@property(nonatomic, copy, nullable) NSString *preferEncoder;
@property(nonatomic, copy, nullable) NSNumber *rumblePercent;
@property(nonatomic, copy, nullable) NSNumber *hapticsPercent;
@property(nonatomic, copy, nullable) NSNumber *stickDeadzone;
@property(nonatomic, copy, nullable) NSNumber *invertLeftY;
@property(nonatomic, copy, nullable) NSNumber *invertRightY;
@end

/// Host-created planes retain NSData without copying. The caller must keep native
/// handles valid and all inputs unchanged until observation returns.
@interface VSPlane : NSObject
@property(nonatomic, readonly) NSUInteger size;
@property(nonatomic, readonly) uint64_t offset;
@property(nonatomic, readonly) uint32_t stride;
+ (instancetype)bytes:(NSData *)data stride:(uint32_t)stride;
+ (instancetype)handle:(uint64_t)handle offset:(uint64_t)offset
                 stride:(uint32_t)stride acquireFence:(int32_t)fence;

/// Callback views only. Read synchronously. Do not retain, close or modify a resource.
/// NO means the resource has expired, the thread differs or the storage is incompatible.
- (BOOL)withBytes:(void (NS_NOESCAPE ^)(const uint8_t *bytes, NSUInteger length))body;
- (BOOL)withHandle:(void (NS_NOESCAPE ^)(uint64_t handle, int32_t acquireFence))body;
- (instancetype)init NS_UNAVAILABLE;
@end

@interface VSMedia : NSObject
@property(nonatomic, readonly) VSMediaKind kind;
@property(nonatomic, readonly) VSStorage storage;
@property(nonatomic) uint64_t sequence;
@property(nonatomic) uint64_t timestampNS;
@property(nonatomic, readonly) uint32_t width;
@property(nonatomic, readonly) uint32_t height;
/// VSPixelFormat for raw video, DRM fourcc for DMA-BUF, VSCodec for coded video, zero for Opus.
@property(nonatomic, readonly) uint32_t format;
@property(nonatomic, readonly) VSVideoFlags flags;
@property(nonatomic, readonly) uint64_t modifier;
@property(nonatomic, copy, readonly) NSArray<VSPlane *> *planes;

+ (instancetype)codedVideo:(NSData *)data codec:(VSCodec)codec flags:(VSVideoFlags)flags;
+ (instancetype)opus:(NSData *)data;
+ (instancetype)rawVideo:(NSArray<VSPlane *> *)planes storage:(VSStorage)storage
                   width:(uint32_t)width height:(uint32_t)height format:(uint32_t)format
                modifier:(uint64_t)modifier;
#if defined(__APPLE__)
/// Retains this CVPixelBuffer for the lifetime of the media object.
/// Returns nil for unsupported formats or dimensions.
+ (nullable instancetype)pixelBuffer:(CVPixelBufferRef)buffer;
/// Observer access is borrowed and read-only. Return only after reads complete.
- (BOOL)withPixelBuffer:(void (NS_NOESCAPE ^)(CVPixelBufferRef buffer))body;
#endif
- (instancetype)init NS_UNAVAILABLE;
@end

@interface VSRequest : NSObject
@property(nonatomic, copy, readonly) NSString *interfaceID;
@property(nonatomic, readonly) uint32_t major;
@property(nonatomic, copy, readonly) NSString *operation;
@property(nonatomic, copy, readonly) NSData *data;

- (instancetype)initWithInterface:(NSString *)interfaceID
                            major:(uint32_t)major
                        operation:(NSString *)operation
                             data:(NSData *)data NS_DESIGNATED_INITIALIZER;
- (instancetype)init NS_UNAVAILABLE;
@end

/// Carries the disposition and original audit ID on success and failure.
/// Use nil as the value for event and cleanup acknowledgements.
/// Reasons and effects must be log-safe, nonempty single lines of at most 255 UTF-8 bytes.
@interface VSResult<__covariant ValueType> : NSObject
@property(nonatomic, readonly) VSStatus status;
@property(nonatomic, readonly) VSAction action;
@property(nonatomic, strong, readonly, nullable) ValueType value;
@property(nonatomic, copy, readonly, nullable) NSString *reason;
@property(nonatomic, copy, readonly, nullable) NSString *effect;
@property(nonatomic, strong, readonly, nullable) NSNumber *auditID;
@property(nonatomic, readonly, nullable) NSError *error;

+ (instancetype)fulfilled:(nullable ValueType)value;
+ (instancetype)fallback:(nullable ValueType)value
                  reason:(NSString *)reason
                  effect:(NSString *)effect
                 auditID:(nullable NSNumber *)auditID;
+ (instancetype)degraded:(nullable ValueType)value
                  reason:(NSString *)reason
                  effect:(NSString *)effect
                 auditID:(nullable NSNumber *)auditID;
+ (instancetype)failed:(VSStatus)status
                reason:(NSString *)reason
                effect:(NSString *)effect
               auditID:(nullable NSNumber *)auditID;
- (instancetype)init NS_UNAVAILABLE;
@end

/// Valid only on the callback's thread until that callback returns.
@interface VSServices : NSObject
- (VSResult<NSData *> *)invoke:(VSRequest *)request;
- (instancetype)init NS_UNAVAILABLE;
@end

typedef NS_ENUM(NSInteger, VSOperation) {
    VSOperationAttach,
    VSOperationPrepare,
    VSOperationEvent,
    VSOperationInvoke,
    VSOperationObserve,
    VSOperationCleanup
};

/// Synchronous, advisory diagnostics. Values and media are never included.
typedef void (^VSLogger)(VSOperation operation, VSResult *warning);

/// A receiver must check its grants, interface ID, major and operation before dispatch.
typedef VSResult<NSData *> *_Nonnull (^VSMethodHandler)(VSRequest *request);
typedef VSResult<VSPlan *> *_Nonnull (^VSPrepareHandler)(VSStream *stream,
                                                         VSServices *_Nullable services);
typedef VSResult<NSNull *> *_Nonnull (^VSEventHandler)(VSStream *stream, VSPhase phase,
                                                       VSServices *_Nullable services);
typedef VSResult<NSNull *> *_Nonnull (^VSObserver)(VSStream *stream, VSMedia *media);
typedef VSResult<NSNull *> *_Nonnull (^VSCleanupHandler)(void);

/// One instance per registration. Callbacks run synchronously and may move
/// between threads. Avoid retaining the host in its own callbacks.
@interface VSPlugin : NSObject
- (instancetype)initWithPrepare:(nullable VSPrepareHandler)prepare
                          event:(nullable VSEventHandler)event
                         invoke:(nullable VSMethodHandler)invoke
                        cleanup:(nullable VSCleanupHandler)cleanup;
- (instancetype)initWithPrepare:(nullable VSPrepareHandler)prepare
                          event:(nullable VSEventHandler)event
                         invoke:(nullable VSMethodHandler)invoke
                        observe:(nullable VSObserver)observe
                        cleanup:(nullable VSCleanupHandler)cleanup NS_DESIGNATED_INITIALIZER;
- (instancetype)init NS_UNAVAILABLE;
@end

/// Call from streaming_plugin_v1 to export an Objective-C plugin.
/// The factory runs only after the ABI and output table have been checked.
FOUNDATION_EXPORT vs_status VSExportPlugin(uint32_t abi, size_t size, vs_plugin *_Nullable table,
                                           VSPlugin *_Nullable (^factory)(void));

/// Each host owns one trusted plugin. Use separate hosts for separate registrations.
/// Concurrent and nested calls report VSStatusBusy. Only the app decides stream policy.
@interface VSHost : NSObject
- (nullable instancetype)initWithPlugin:(VSPlugin *)plugin
                               services:(nullable VSMethodHandler)services
                                  error:(NSError *_Nullable *_Nullable)error;
- (nullable instancetype)initWithPluginURL:(NSURL *)fileURL
                                  services:(nullable VSMethodHandler)services
                                     error:(NSError *_Nullable *_Nullable)error;
- (nullable instancetype)initWithPlugin:(VSPlugin *)plugin
                               services:(nullable VSMethodHandler)services
                                 logger:(nullable VSLogger)logger
                                  error:(NSError *_Nullable *_Nullable)error;
- (nullable instancetype)initWithPluginURL:(NSURL *)fileURL
                                  services:(nullable VSMethodHandler)services
                                    logger:(nullable VSLogger)logger
                                     error:(NSError *_Nullable *_Nullable)error;
- (nullable instancetype)initWithFactory:(vs_entry_fn)factory
                                services:(nullable VSMethodHandler)services
                                  logger:(nullable VSLogger)logger
                                   error:(NSError *_Nullable *_Nullable)error;
- (instancetype)init NS_UNAVAILABLE;

/// Registered callbacks at attachment time. Hosts independently grant access.
@property(nonatomic, readonly) VSCapabilities capabilities;
/// Supply media only when the observer has explicit permission for this stream.
- (VSResult<NSNull *> *)observe:(VSMedia *)media stream:(VSStream *)stream;
- (VSResult<VSPlan *> *)prepare:(VSStream *)stream;
- (VSResult<NSNull *> *)notify:(VSPhase)phase stream:(VSStream *)stream;
- (VSResult<NSData *> *)invoke:(VSRequest *)request;
/// Idempotent. After dispatch a cleanup failure is advisory and the host is closed.
/// A busy result means the operation is still in flight. Retry once it returns.
- (VSResult<NSNull *> *)close;

#if defined(__APPLE__)
/// Run on a background queue and deliver one result to the chosen queue.
/// One pending asynchronous call per host. Competing submissions report busy.
/// Media and scoped service access remain strictly synchronous.
- (void)prepare:(VSStream *)stream completionQueue:(dispatch_queue_t)queue
     completion:(void (^)(VSResult<VSPlan *> *result))completion;
- (void)notify:(VSPhase)phase stream:(VSStream *)stream completionQueue:(dispatch_queue_t)queue
    completion:(void (^)(VSResult<NSNull *> *result))completion;
- (void)invoke:(VSRequest *)request completionQueue:(dispatch_queue_t)queue
    completion:(void (^)(VSResult<NSData *> *result))completion;
- (void)closeOnQueue:(dispatch_queue_t)queue completion:(void (^)(VSResult<NSNull *> *result))completion;
#endif
@end

NS_ASSUME_NONNULL_END
#endif
