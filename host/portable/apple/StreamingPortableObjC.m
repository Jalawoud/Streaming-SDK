#import "StreamingPortableObjC.h"
#include <string.h>

NSString *const VSErrorDomain = @"org.streaming.portable";

static NSError *VSError(vs_status status) {
    NSString *message = [NSString stringWithUTF8String:vs_status_message(status)];
    return [NSError errorWithDomain:VSErrorDomain code:status
                           userInfo:@{NSLocalizedDescriptionKey: message}];
}

@implementation VSRequest
- (instancetype)initWithInterface:(NSString *)interfaceID major:(uint32_t)major
                        operation:(NSString *)operation data:(NSData *)data {
    if ((self = [super init])) {
        _interfaceID = [interfaceID copy];
        _major = major;
        _operation = [operation copy];
        _data = [data copy];
    }
    return self;
}
@end

@implementation VSResult
- (instancetype)initWithStatus:(VSStatus)status action:(VSAction)action value:(id)value
                        reason:(NSString *)reason effect:(NSString *)effect auditID:(NSNumber *)auditID {
    if ((self = [super init])) {
        _status = status;
        _action = action;
        _value = value;
        _reason = [reason copy];
        _effect = [effect copy];
        _auditID = auditID;
    }
    return self;
}

+ (instancetype)fulfilled:(id)value {
    return [[self alloc] initWithStatus:VSStatusOK action:VSActionFulfilled value:value
                                 reason:nil effect:nil auditID:nil];
}

+ (instancetype)fallback:(id)value reason:(NSString *)reason effect:(NSString *)effect
                 auditID:(NSNumber *)auditID {
    return [[self alloc] initWithStatus:VSStatusOK action:VSActionFallback value:value
                                 reason:reason effect:effect auditID:auditID];
}

+ (instancetype)degraded:(id)value reason:(NSString *)reason effect:(NSString *)effect
                 auditID:(NSNumber *)auditID {
    return [[self alloc] initWithStatus:VSStatusOK action:VSActionDegraded value:value
                                 reason:reason effect:effect auditID:auditID];
}

+ (instancetype)failed:(VSStatus)status reason:(NSString *)reason effect:(NSString *)effect
               auditID:(NSNumber *)auditID {
    return [[self alloc] initWithStatus:status action:VSActionFailure value:nil
                                 reason:reason effect:effect auditID:auditID];
}

- (NSError *)error {
    return self.status == VSStatusOK ? nil : VSError(self.status);
}
@end

@implementation VSStream
- (instancetype)init {
    if ((self = [super init])) {
        _codec = VSCodecH264;
        _bitDepth = 8;
        _chroma = 420;
    }
    return self;
}

+ (instancetype)streamFrom:(const vs_stream *)input {
    VSStream *stream = [self new];
    stream.sessionID = input->session_id;
    stream.generation = input->generation;
    stream.bitrateBps = input->bitrate_bps;
    stream.appID = input->app_id;
    stream.width = input->width;
    stream.height = input->height;
    stream.fps = input->fps;
    stream.codec = input->codec;
    stream.bitDepth = input->bit_depth;
    stream.chroma = input->chroma;
    stream.audioDurationMs = input->audio_duration_ms;
    stream.resuming = (input->flags & VS_RESUMING) != 0;
    stream.hdrRequested = (input->flags & VS_HDR_REQUESTED) != 0;
    stream.audio = (input->flags & VS_AUDIO) != 0;
    stream.controller = (input->flags & VS_CONTROLLER) != 0;
    stream.hapticsPCM = (input->flags & VS_HAPTICS_PCM) != 0;
    return stream;
}

- (vs_stream)nativeStream {
    return (vs_stream){
        .session_id = _sessionID, .generation = _generation, .bitrate_bps = _bitrateBps,
        .app_id = _appID, .width = _width, .height = _height, .fps = _fps, .codec = _codec,
        .bit_depth = _bitDepth, .chroma = _chroma, .audio_duration_ms = _audioDurationMs,
        .flags = (_resuming ? VS_RESUMING : 0) | (_hdrRequested ? VS_HDR_REQUESTED : 0) |
                 (_audio ? VS_AUDIO : 0) | (_controller ? VS_CONTROLLER : 0) |
                 (_hapticsPCM ? VS_HAPTICS_PCM : 0)
    };
}
@end

// Reject truncation, embedded NUL and lossy conversions before passing C strings.
static BOOL VSWriteText(NSString *text, char *field, size_t capacity) {
    return [text getCString:field maxLength:capacity encoding:NSUTF8StringEncoding] &&
           strlen(field) == [text lengthOfBytesUsingEncoding:NSUTF8StringEncoding];
}

static BOOL VSWriteNumber(NSNumber *number, uint32_t flag, uint32_t *field, vs_plan *output) {
    if (!number) return YES;
    uint32_t value = number.unsignedIntValue;
    if (![number isEqualToNumber:@(value)]) return NO;
    output->fields |= flag;
    *field = value;
    return YES;
}

@implementation VSPlan
+ (instancetype)planFrom:(const vs_plan *)input {
    VSPlan *plan = [self new];
    if (input->fields & VS_PREFER_ENCODER)
        plan.preferEncoder = [NSString stringWithUTF8String:input->prefer_encoder];
    if (input->fields & VS_RUMBLE_PERCENT) plan.rumblePercent = @(input->rumble_percent);
    if (input->fields & VS_HAPTICS_PERCENT) plan.hapticsPercent = @(input->haptics_percent);
    if (input->fields & VS_STICK_DEADZONE) plan.stickDeadzone = @(input->stick_deadzone);
    if (input->fields & VS_INVERT_LEFT_Y) plan.invertLeftY = @(input->invert_left_y != 0);
    if (input->fields & VS_INVERT_RIGHT_Y) plan.invertRightY = @(input->invert_right_y != 0);
    return plan;
}

- (BOOL)writePlan:(vs_plan *)output {
    *output = (vs_plan){0};
    if (_preferEncoder) {
        if (!VSWriteText(_preferEncoder, output->prefer_encoder, sizeof output->prefer_encoder)) return NO;
        output->fields |= VS_PREFER_ENCODER;
    }
    return VSWriteNumber(_rumblePercent, VS_RUMBLE_PERCENT, &output->rumble_percent, output) &&
           VSWriteNumber(_hapticsPercent, VS_HAPTICS_PERCENT, &output->haptics_percent, output) &&
           VSWriteNumber(_stickDeadzone, VS_STICK_DEADZONE, &output->stick_deadzone, output) &&
           VSWriteNumber(_invertLeftY, VS_INVERT_LEFT_Y, &output->invert_left_y, output) &&
           VSWriteNumber(_invertRightY, VS_INVERT_RIGHT_Y, &output->invert_right_y, output);
}
@end

// The runtime validates normal dispatch. A rejected embedded registration
// and services supplied directly by a C host can bypass that validation.
static NSString *VSReadText(const char *text, size_t capacity) {
    size_t length = strnlen(text, capacity);
    if (!length || length == capacity) return nil;
    NSString *message = [[NSString alloc] initWithBytes:text length:length encoding:NSUTF8StringEncoding];
    if (![message stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].length)
        return nil;
    for (NSUInteger i = 0; i < message.length; ++i) {
        unichar c = [message characterAtIndex:i];
        if (c < 32 || (c >= 127 && c <= 159) || c == 0x2028 || c == 0x2029) return nil;
    }
    return message;
}

static VSResult *VSDecode(vs_status status, vs_outcome outcome, id value) {
    if (status == VS_OK && outcome.action == VS_FULFILLED && !outcome.has_audit_id &&
        !outcome.reason[0] && !outcome.effect[0]) return [VSResult fulfilled:value];
    NSNumber *auditID = outcome.has_audit_id == 1 ? @(outcome.audit_id) : nil;
    NSString *reason = VSReadText(outcome.reason, sizeof outcome.reason);
    NSString *effect = VSReadText(outcome.effect, sizeof outcome.effect);
    BOOL consistent = status == VS_OK
        ? outcome.action == VS_FALLBACK || outcome.action == VS_DEGRADED
        : status >= VS_INVALID && status <= VS_DENIED && outcome.action == VS_FAILURE;
    if (!consistent || outcome.has_audit_id > 1 || !reason || !effect)
        return [VSResult failed:VSStatusContract reason:@"The provider returned an invalid disposition"
                         effect:@"The host cannot use this reply" auditID:auditID];
    return [[VSResult alloc] initWithStatus:status action:outcome.action value:value
                                     reason:reason effect:effect auditID:auditID];
}

static VSResult *VSUnavailable(VSStatus status, NSString *reason) {
    return [VSResult failed:status reason:reason effect:@"The operation was not dispatched" auditID:nil];
}

static VSResult *VSCall(VSRequest *request, vs_invoke_fn invoke, void *context) {
    char interfaceID[129], operation[129];
    if (!request.data || !VSWriteText(request.interfaceID, interfaceID, sizeof interfaceID) ||
        !VSWriteText(request.operation, operation, sizeof operation))
        return VSUnavailable(VSStatusInvalid, @"The method request contains invalid names or missing data");
    NSData *data __attribute__((objc_precise_lifetime)) = request.data;
    vs_request input = {interfaceID, operation, request.major, data.bytes, data.length};
    NSMutableData *output = [NSMutableData dataWithLength:VS_MAX_BYTES];
    size_t written = SIZE_MAX;
    vs_outcome outcome = {0};
    vs_status status = invoke(context, &input, output.mutableBytes, output.length, &written, &outcome);
    if (status != VS_OK) return VSDecode(status, outcome, nil);
    if (written > output.length)
        return [VSResult failed:VSStatusContract reason:@"The provider returned an invalid reply size"
                         effect:@"The host ignored the reply bytes"
                        auditID:outcome.has_audit_id == 1 ? @(outcome.audit_id) : nil];
    output.length = written;
    return VSDecode(status, outcome, [output copy]);
}

@implementation VSServices {
    NSThread *_thread;
    const vs_services *_table;
    BOOL _active;
}
- (instancetype)initWithTable:(const vs_services *)table {
    if ((self = [super init])) {
        _thread = NSThread.currentThread;
        _table = table;
    }
    return self;
}

- (void)invalidate { _table = NULL; }

- (VSResult<NSData *> *)invoke:(VSRequest *)request {
    // Check thread identity before touching callback-scoped state.
    if (NSThread.currentThread != _thread || !_table || !_table->invoke)
        return VSUnavailable(VSStatusUnavailable, @"The service is outside its callback scope");
    if (_active) return VSUnavailable(VSStatusBusy, @"The service is already dispatching a call");
    _active = YES;
    @try {
        return VSCall(request, _table->invoke, _table->context);
    } @finally {
        _active = NO;
    }
}
@end

@interface VSMedia (Dispatch)
+ (instancetype)borrowedMedia:(const vs_media *)input;
- (void)invalidate;
- (BOOL)writeMedia:(vs_media *)output planes:(vs_plane *)planes;
@end

@interface VSPlugin ()
@property(nonatomic, copy, readonly) VSPrepareHandler prepare;
@property(nonatomic, copy, readonly) VSEventHandler event;
@property(nonatomic, copy, readonly) VSMethodHandler invoke;
@property(nonatomic, copy, readonly) VSObserver observe;
@property(nonatomic, copy, readonly) VSCleanupHandler cleanup;
@end

@implementation VSPlugin
- (instancetype)initWithPrepare:(VSPrepareHandler)prepare event:(VSEventHandler)event
                         invoke:(VSMethodHandler)invoke cleanup:(VSCleanupHandler)cleanup {
    return [self initWithPrepare:prepare event:event invoke:invoke observe:nil cleanup:cleanup];
}

- (instancetype)initWithPrepare:(VSPrepareHandler)prepare event:(VSEventHandler)event
                         invoke:(VSMethodHandler)invoke observe:(VSObserver)observe
                        cleanup:(VSCleanupHandler)cleanup {
    if ((self = [super init])) {
        _prepare = [prepare copy];
        _event = [event copy];
        _invoke = [invoke copy];
        _observe = [observe copy];
        _cleanup = [cleanup copy];
    }
    return self;
}
@end

static VSResult *VSInvalidReply(NSNumber *auditID) {
    return [VSResult failed:VSStatusContract reason:@"The Objective-C callback supplied an invalid reply"
                     effect:@"The host cannot use the reply" auditID:auditID];
}

static vs_status VSFinish(VSResult *result, vs_outcome *outcome) {
    uint64_t receipt = result.auditID.unsignedLongLongValue;
    BOOL validReceipt = result.auditID && [result.auditID isEqualToNumber:@(receipt)];
    *outcome = (vs_outcome){.action = result.action, .has_audit_id = validReceipt, .audit_id = receipt};
    if (!result || (result.auditID && !validReceipt) ||
        (result.reason && !VSWriteText(result.reason, outcome->reason, sizeof outcome->reason)) ||
        (result.effect && !VSWriteText(result.effect, outcome->effect, sizeof outcome->effect))) {
        *outcome = (vs_outcome){.action = VS_FAILURE,
            .has_audit_id = validReceipt, .audit_id = validReceipt ? receipt : 0,
            .reason = "The Objective-C callback omitted or could not encode its reply",
            .effect = "The host cannot use the reply"};
        return VS_CONTRACT;
    }
    return result.status;
}

// Each path into managed code drains its own temporaries. Never pass an
// Objective-C exception or a user-supplied exception message across the ABI.
static vs_status VSDispatch(vs_outcome *outcome, const vs_services *services,
                            VSResult *(^callback)(VSServices *)) {
    if (!outcome) return VS_INVALID;
    @try {
        @autoreleasepool {
            VSServices *scope = services ? [[VSServices alloc] initWithTable:services] : nil;
            @try {
                return VSFinish(callback(scope), outcome);
            } @finally {
                [scope invalidate];
            }
        }
    } @catch (...) {
        *outcome = (vs_outcome){.action = VS_FAILURE,
            .reason = "The Objective-C callback raised an exception",
            .effect = "The host continues without this callback result"};
        return VS_FAILED;
    }
}

static vs_status VSPrepare(void *context, const vs_services *services, const vs_stream *stream,
                           vs_plan *plan, vs_outcome *outcome) {
    return VSDispatch(outcome, services, ^VSResult *(VSServices *scope) {
        VSPlugin *plugin = (__bridge VSPlugin *)context;
        VSResult<VSPlan *> *result = plugin.prepare([VSStream streamFrom:stream], scope);
        if (result.status == VSStatusOK && ![result.value writePlan:plan]) return VSInvalidReply(result.auditID);
        return result;
    });
}

static vs_status VSEvent(void *context, const vs_services *services, const vs_stream *stream,
                         uint32_t phase, vs_outcome *outcome) {
    return VSDispatch(outcome, services, ^VSResult *(VSServices *scope) {
        VSPlugin *plugin = (__bridge VSPlugin *)context;
        return plugin.event([VSStream streamFrom:stream], phase, scope);
    });
}

static vs_status VSMethod(void *context, const vs_request *request, uint8_t *output,
                          size_t capacity, size_t *written, vs_outcome *outcome) {
    return VSDispatch(outcome, NULL, ^VSResult *(VSServices *scope) {
        (void)scope;
        VSMethodHandler invoke = ((__bridge VSPlugin *)context).invoke;
        VSRequest *input = [[VSRequest alloc]
            initWithInterface:[NSString stringWithUTF8String:request->interface_id]
                        major:request->major
                    operation:[NSString stringWithUTF8String:request->operation]
                         data:[NSData dataWithBytes:request->data length:request->size]];
        VSResult<NSData *> *result = invoke(input);
        if (result.status != VSStatusOK) return result;
        if (!result.value) return VSInvalidReply(result.auditID);
        NSData *bytes = result.value;
        if (bytes.length > capacity)
            return [VSResult failed:VSStatusLimit reason:@"The reply exceeds the supplied capacity"
                             effect:@"No reply bytes were delivered" auditID:result.auditID];
        if (bytes.length) memcpy(output, bytes.bytes, bytes.length);
        *written = bytes.length;
        return result;
    });
}

static vs_status VSObserve(void *context, const vs_stream *stream, const vs_media *media,
                           vs_outcome *outcome) {
    return VSDispatch(outcome, NULL, ^VSResult *(VSServices *scope) {
        (void)scope;
        VSPlugin *plugin = (__bridge VSPlugin *)context;
        VSMedia *view = [VSMedia borrowedMedia:media];
        @try {
            return plugin.observe([VSStream streamFrom:stream], view);
        } @finally {
            [view invalidate];
        }
    });
}

static vs_status VSDestroy(void *context, vs_outcome *outcome) {
    return VSDispatch(outcome, NULL, ^VSResult *(VSServices *scope) {
        (void)scope;
        VSPlugin *plugin = (__bridge_transfer VSPlugin *)context;
        return plugin.cleanup ? plugin.cleanup() : [VSResult fulfilled:nil];
    });
}

vs_status VSExportPlugin(uint32_t abi, size_t size, vs_plugin *table, VSPlugin *(^factory)(void)) {
    size_t prefix = offsetof(vs_plugin, observe);
    if (abi != VS_ABI_VERSION || (size != prefix && size < sizeof *table)) return VS_INCOMPATIBLE;
    if (!table || !factory) return VS_INVALID;
    @try {
        @autoreleasepool {
            VSPlugin *plugin = factory();
            if (!plugin) return VS_FAILED;
            if (size == prefix && plugin.observe) {
                // A prefix host cannot represent a required observer. Retire the
                // instance without replacing the compatibility error.
                vs_outcome ignored = {0};
                VSDestroy((__bridge_retained void *)plugin, &ignored);
                return VS_INCOMPATIBLE;
            }
            size_t usable = size >= sizeof *table ? sizeof *table : prefix;
            vs_plugin descriptor = {
                .abi_version = VS_ABI_VERSION, .struct_size = (uint32_t)usable,
                .prepare = plugin.prepare ? VSPrepare : NULL,
                .event = plugin.event ? VSEvent : NULL,
                .invoke = plugin.invoke ? VSMethod : NULL,
                .destroy = VSDestroy,
                .observe = plugin.observe ? VSObserve : NULL
            };
            descriptor.context = (__bridge_retained void *)plugin;
            memcpy(table, &descriptor, usable);
            return VS_OK;
        }
    } @catch (...) {
        return VS_FAILED;
    }
}

static vs_status VSInvokeHost(void *context, const vs_request *request, uint8_t *output,
                              size_t capacity, size_t *written, vs_outcome *outcome) {
    return vs_invoke(context, request, output, capacity, written, outcome);
}

// A diagnostic never owns a reply payload or decides the operation's result.
static VSResult *VSReport(VSLogger logger, VSOperation operation, VSResult *result) {
    static _Thread_local BOOL reporting;
    if (logger && result.action != VSActionFulfilled && !reporting) {
        reporting = YES;
        @try {
            logger(operation, [[VSResult alloc] initWithStatus:result.status action:result.action
                  value:nil reason:result.reason effect:result.effect auditID:result.auditID]);
        } @catch (...) {
            // A dropped diagnostic must not unwind through the caller's operation.
        } @finally {
            reporting = NO;
        }
    }
    return result;
}

static vs_status VSAttach(vs_plugin *plugin, vs_host **host, VSLogger logger) {
    vs_status status = vs_attach(plugin, host);
    if (status != VS_OK && plugin->destroy) {
        vs_outcome cleanup = {0};
        vs_status retired = plugin->destroy(plugin->context, &cleanup);
        VSReport(logger, VSOperationCleanup, VSDecode(retired, cleanup, nil));
    }
    return status;
}

static void VSReportRollback(VSLogger logger, vs_outcome rollback) {
    if (rollback.action == VS_PENDING) return;
    // The runtime returns the original startup status independently. The
    // cleanup disposition reports whether retirement itself succeeded.
    vs_status cleanup = rollback.action == VS_FAILURE ? VS_FAILED : VS_OK;
    VSReport(logger, VSOperationCleanup, VSDecode(cleanup, rollback, nil));
}

static VSResult *VSClose(vs_host *host, VSLogger logger) {
    vs_outcome outcome = {0};
    vs_status status = vs_close(host, &outcome);
    return VSReport(logger, VSOperationCleanup, VSDecode(status, outcome, nil));
}

@implementation VSHost {
    NSLock *_lock;
    vs_host *_host;
    VSPlugin *_services;
    VSLogger _logger;
#if defined(__APPLE__)
    dispatch_semaphore_t _pending;
#endif
}

- (instancetype)initWithServices:(VSMethodHandler)services logger:(VSLogger)logger
                           error:(NSError **)error open:(vs_status (^)(vs_host **))open {
    if ((self = [super init])) {
        _lock = [NSLock new];
#if defined(__APPLE__)
        _pending = dispatch_semaphore_create(1);
#endif
        _logger = [logger copy];
        if (services)
            _services = [[VSPlugin alloc] initWithPrepare:nil event:nil invoke:services cleanup:nil];
        vs_status status = vs_abi_version() == VS_ABI_VERSION ? open(&_host) : VS_INCOMPATIBLE;
        if (status != VS_OK) {
            NSError *failure = VSError(status);
            VSReport(_logger, VSOperationAttach, VSUnavailable(status, failure.localizedDescription));
            if (error) *error = failure;
            return nil;
        }
        _capabilities = vs_capabilities(_host);
    }
    return self;
}

- (instancetype)initWithPlugin:(VSPlugin *)plugin services:(VSMethodHandler)services
                         error:(NSError **)error {
    return [self initWithPlugin:plugin services:services logger:nil error:error];
}

- (instancetype)initWithPlugin:(VSPlugin *)plugin services:(VSMethodHandler)services
                        logger:(VSLogger)logger error:(NSError **)error {
    return [self initWithServices:services logger:logger error:error open:^vs_status(vs_host **host) {
        vs_plugin table = {0};
        vs_status status = VSExportPlugin(VS_ABI_VERSION, sizeof table, &table, ^{ return plugin; });
        return status == VS_OK ? VSAttach(&table, host, logger) : status;
    }];
}

- (instancetype)initWithFactory:(vs_entry_fn)factory services:(VSMethodHandler)services
                         logger:(VSLogger)logger error:(NSError **)error {
    return [self initWithServices:services logger:logger error:error open:^vs_status(vs_host **host) {
        vs_outcome rollback = {0};
        vs_status status = vs_create(factory, host, &rollback);
        VSReportRollback(logger, rollback);
        return status;
    }];
}

- (instancetype)initWithPluginURL:(NSURL *)fileURL services:(VSMethodHandler)services
                            error:(NSError **)error {
    return [self initWithPluginURL:fileURL services:services logger:nil error:error];
}

- (instancetype)initWithPluginURL:(NSURL *)fileURL services:(VSMethodHandler)services
                           logger:(VSLogger)logger error:(NSError **)error {
    return [self initWithServices:services logger:logger error:error open:^vs_status(vs_host **host) {
        NSString *path = fileURL.path;
        const char *utf8 = path.UTF8String;
        if (!fileURL.isFileURL || !path.isAbsolutePath || !utf8 ||
            strlen(utf8) != [path lengthOfBytesUsingEncoding:NSUTF8StringEncoding]) return VS_INVALID;
        vs_outcome rollback = {0};
        vs_status status = vs_open_with_rollback(utf8, host, &rollback);
        VSReportRollback(logger, rollback);
        return status;
    }];
}

- (void)dealloc {
    if (_host) VSClose(_host, _logger);
}

// Hold a lease on self across foreign calls, even when the callback drops
// the caller's last reference. tryLock avoids waiting on a nested call.
- (VSResult *)perform:(VSOperation)operation call:(VSResult *(^)(vs_host *, const vs_services *))call {
    VSHost *owner __attribute__((objc_precise_lifetime)) = self;
    if (![owner->_lock tryLock])
        return VSReport(_logger, operation, VSUnavailable(VSStatusBusy, @"The plugin is already in use"));
    @try {
        if (!_host) return VSReport(_logger, operation, VSUnavailable(VSStatusUnavailable, @"The plugin is closed"));
        vs_services services = {(__bridge void *)_services, VSMethod};
        return VSReport(_logger, operation, call(_host, _services ? &services : NULL));
    } @finally {
        [_lock unlock];
    }
}

- (VSResult<NSNull *> *)observe:(VSMedia *)media stream:(VSStream *)stream {
    return [self perform:VSOperationObserve call:^VSResult *(vs_host *host, const vs_services *services) {
        (void)services;
        VSMedia *owner __attribute__((objc_precise_lifetime)) = media;
        vs_stream input = stream.nativeStream;
        vs_media frame;
        vs_plane planes[VS_MAX_PLANES];
        if (![owner writeMedia:&frame planes:planes])
            return VSUnavailable(VSStatusInvalid, @"The media plane list is invalid or borrowed");
        vs_outcome outcome = {0};
        vs_status status = vs_observe(host, &input, &frame, &outcome);
        return VSDecode(status, outcome, nil);
    }];
}

- (VSResult<VSPlan *> *)prepare:(VSStream *)stream {
    return [self perform:VSOperationPrepare call:^VSResult *(vs_host *host, const vs_services *services) {
        vs_stream input = stream.nativeStream;
        vs_plan plan = {0};
        vs_outcome outcome = {0};
        vs_status status = vs_prepare(host, services, &input, &plan, &outcome);
        return VSDecode(status, outcome, status == VS_OK ? [VSPlan planFrom:&plan] : nil);
    }];
}

- (VSResult<NSNull *> *)notify:(VSPhase)phase stream:(VSStream *)stream {
    return [self perform:VSOperationEvent call:^VSResult *(vs_host *host, const vs_services *services) {
        vs_stream input = stream.nativeStream;
        vs_outcome outcome = {0};
        vs_status status = vs_event(host, services, &input, phase, &outcome);
        return VSDecode(status, outcome, nil);
    }];
}

- (VSResult<NSData *> *)invoke:(VSRequest *)request {
    return [self perform:VSOperationInvoke call:^VSResult *(vs_host *host, const vs_services *services) {
        (void)services;
        return VSCall(request, VSInvokeHost, host);
    }];
}

- (VSResult<NSNull *> *)close {
    VSHost *owner __attribute__((objc_precise_lifetime)) = self;
    if (![owner->_lock tryLock])
        return VSReport(_logger, VSOperationCleanup, VSUnavailable(VSStatusBusy, @"The plugin is already in use"));
    @try {
        if (!_host) return [VSResult fulfilled:nil];
        vs_host *host = _host;
        _host = NULL;
        _services = nil;
        return VSClose(host, _logger);
    } @finally {
        [_lock unlock];
    }
}

#if defined(__APPLE__)
- (void)enqueue:(VSOperation)operation work:(VSResult *(^)(void))work
          queue:(dispatch_queue_t)queue completion:(void (^)(VSResult *))completion {
    if (dispatch_semaphore_wait(_pending, DISPATCH_TIME_NOW)) {
        VSResult *busy = VSReport(_logger, operation,
            VSUnavailable(VSStatusBusy, @"An asynchronous operation is already pending"));
        dispatch_async(queue, ^{ completion(busy); });
        return;
    }
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        @autoreleasepool {
            VSResult *result = work();
            dispatch_semaphore_signal(self->_pending);
            dispatch_async(queue, ^{ completion(result); });
        }
    });
}

- (void)prepare:(VSStream *)stream completionQueue:(dispatch_queue_t)queue
     completion:(void (^)(VSResult<VSPlan *> *))completion {
    vs_stream snapshot = stream.nativeStream;
    [self enqueue:VSOperationPrepare work:^{
        return [self prepare:[VSStream streamFrom:&snapshot]];
    } queue:queue completion:completion];
}

- (void)notify:(VSPhase)phase stream:(VSStream *)stream completionQueue:(dispatch_queue_t)queue
    completion:(void (^)(VSResult<NSNull *> *))completion {
    vs_stream snapshot = stream.nativeStream;
    [self enqueue:VSOperationEvent work:^{
        return [self notify:phase stream:[VSStream streamFrom:&snapshot]];
    } queue:queue completion:completion];
}

- (void)invoke:(VSRequest *)request completionQueue:(dispatch_queue_t)queue
    completion:(void (^)(VSResult<NSData *> *))completion {
    [self enqueue:VSOperationInvoke work:^{ return [self invoke:request]; }
            queue:queue completion:completion];
}

- (void)closeOnQueue:(dispatch_queue_t)queue completion:(void (^)(VSResult<NSNull *> *))completion {
    [self enqueue:VSOperationCleanup work:^{ return [self close]; }
            queue:queue completion:completion];
}
#endif
@end
