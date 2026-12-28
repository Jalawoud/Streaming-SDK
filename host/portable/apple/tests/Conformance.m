#if __has_include(<CStreamingPortable/CStreamingPortable.h>)
#import <CStreamingPortable/CStreamingPortable.h>
#else
#import "StreamingPortableObjC.h"
#endif
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>

#define CHECK(test) do { \
    if (!(test)) { fprintf(stderr, "%s:%d: %s\n", __FILE__, __LINE__, #test); abort(); } \
} while (0)

static VSRequest *query(NSString *operation, NSData *data) {
    return [[VSRequest alloc] initWithInterface:@"example.session" major:1 operation:operation data:data];
}

static void checkDynamic(NSString *path) {
    NSURL *url = [NSURL fileURLWithPath:path];
    NSError *error = nil;
    VSHost *first = [[VSHost alloc] initWithPluginURL:url services:nil error:&error];
    VSHost *second = [[VSHost alloc] initWithPluginURL:url services:nil error:&error];
    CHECK(first && second && !error);
    CHECK(first.capabilities == (VSCapabilityPrepare | VSCapabilityEvent | VSCapabilityInvoke));
    VSStream *stream = [VSStream new];
    VSResult<VSPlan *> *plan = [first prepare:stream];
    CHECK(!plan.error && plan.action == VSActionFulfilled);
    CHECK([plan.value.stickDeadzone isEqual:@4096] && [plan.value.invertRightY isEqual:@YES]);
    CHECK([plan.value.rumblePercent isEqual:@50] && !plan.value.invertLeftY);
    CHECK(!plan.value.preferEncoder && !plan.value.hapticsPercent);
    VSRequest *phase = query(@"phase", [NSData data]);
    for (uint8_t i = VSPhasePreparing; i <= VSPhaseAppRetiring; ++i) {
        CHECK([first notify:i stream:stream].action == VSActionFulfilled);
        CHECK([[first invoke:phase].value isEqual:[NSData dataWithBytes:&i length:1]]);
    }
    CHECK([[second invoke:phase].value isEqual:[NSData dataWithBytes:"\0" length:1]]);
    CHECK([first invoke:query(@"other", [NSData data])].status == VSStatusUnsupported);
    CHECK([first close].status == VSStatusOK && [first close].status == VSStatusOK);
    CHECK([first prepare:stream].status == VSStatusUnavailable);
    CHECK([second notify:VSPhasePaused stream:stream].status == VSStatusOK);
    CHECK([second close].status == VSStatusOK);
}

struct race {
    __unsafe_unretained VSServices *services;
    __unsafe_unretained VSHost *host;
};
static void *otherThread(void *arg) {
    @autoreleasepool {
        struct race *race = arg;
        CHECK([race->services invoke:query(@"echo", [NSData data])].status == VSStatusUnavailable);
        CHECK([race->host close].status == VSStatusBusy);
        CHECK([race->host prepare:[VSStream new]].status == VSStatusBusy);
    }
    return NULL;
}

static void checkServices(void) {
    NSData *bytes = [NSData dataWithBytes:"\0A\xFF" length:3];
    VSRequest *echo = query(@"echo", bytes);
    __block __weak VSHost *weakHost;
    __block VSServices *expired;
    __block NSUInteger calls = 0;
    VSMethodHandler services = ^VSResult *(VSRequest *request) {
        ++calls;
        if (![request.interfaceID isEqualToString:@"example.session"] || request.major != 1 ||
            ![request.operation isEqualToString:@"echo"])
            return [VSResult failed:VSStatusDenied reason:@"No operation grant"
                              effect:@"The method did not run" auditID:@(UINT64_MAX)];
        return [VSResult fulfilled:request.data];
    };
    VSPlugin *plugin = [[VSPlugin alloc] initWithPrepare:^VSResult *(VSStream *stream, VSServices *scope) {
        CHECK(stream.sessionID == UINT64_MAX && stream.generation == UINT64_MAX - 1);
        CHECK(stream.bitrateBps == UINT64_C(5100000000) && stream.appID == UINT32_MAX);
        CHECK(stream.fps == 120 && stream.width == 3840 && stream.height == 2160);
        CHECK(stream.codec == VSCodecHEVC && stream.chroma == 444 && stream.bitDepth == 10);
        CHECK(stream.resuming && stream.hdrRequested && stream.audio && stream.audioDurationMs == 5);
        CHECK(stream.controller && stream.hapticsPCM);
        CHECK([weakHost close].status == VSStatusBusy);
        CHECK([[scope invoke:echo].value isEqual:bytes]);
        expired = scope;
        struct race race = {scope, weakHost};
        pthread_t thread;
        CHECK(pthread_create(&thread, NULL, otherThread, &race) == 0);
        CHECK(pthread_join(thread, NULL) == 0);
        VSPlan *plan = [VSPlan new];
        plan.preferEncoder = @"provider/backend";
        plan.rumblePercent = @0;
        plan.hapticsPercent = @100;
        plan.stickDeadzone = @32767;
        plan.invertLeftY = @NO;
        plan.invertRightY = @YES;
        return [VSResult fulfilled:plan];
    } event:^VSResult *(VSStream *stream, VSPhase phase, VSServices *scope) {
        CHECK([expired invoke:echo].status == VSStatusUnavailable);
        CHECK(stream.hapticsPCM && phase == VSPhaseConnected);
        VSResult *denied = [scope invoke:query(@"private", bytes)];
        CHECK(denied.status == VSStatusDenied);
        return denied;
    } invoke:services cleanup:nil];
    VSHost *host = [[VSHost alloc] initWithPlugin:plugin services:services error:NULL];
    weakHost = host;
    CHECK(host);
    VSStream *stream = [VSStream new];
    stream.sessionID = UINT64_MAX;
    stream.generation = UINT64_MAX - 1;
    stream.bitrateBps = UINT64_C(5100000000);
    stream.appID = UINT32_MAX;
    stream.width = 3840;
    stream.height = 2160;
    stream.fps = 120;
    stream.codec = VSCodecHEVC;
    stream.chroma = 444;
    stream.bitDepth = 10;
    stream.audioDurationMs = 5;
    stream.resuming = stream.audio = stream.hdrRequested = stream.controller = stream.hapticsPCM = YES;
    VSPlan *plan = [host prepare:stream].value;
    CHECK([plan.preferEncoder isEqual:@"provider/backend"] && [plan.hapticsPercent isEqual:@100]);
    CHECK([plan.rumblePercent isEqual:@0] && [plan.stickDeadzone isEqual:@32767]);
    CHECK([plan.invertLeftY isEqual:@NO] && [plan.invertRightY isEqual:@YES]);
    CHECK(calls == 1 && [expired invoke:echo].status == VSStatusUnavailable);
    VSResult *result = [host notify:VSPhaseConnected stream:stream];
    CHECK(result.error.code == VSStatusDenied && [result.error.domain isEqual:VSErrorDomain]);
    CHECK([result.auditID isEqual:@(UINT64_MAX)] && [result.reason isEqual:@"No operation grant"]);
    CHECK([result.effect isEqual:@"The method did not run"]);
    CHECK([[host invoke:echo].value isEqual:bytes]);
    CHECK(calls == 3);
    CHECK([host invoke:query(@"echo\0other", bytes)].status == VSStatusInvalid);
    CHECK([host invoke:query(@"echo", [NSMutableData dataWithLength:VS_MAX_BYTES + 1])].status == VSStatusLimit);
    CHECK(calls == 3);
    CHECK([host close].status == VSStatusOK && [expired invoke:echo].status == VSStatusUnavailable);
}

// A foreign host can call the exported event directly, bypassing vs_event.
static vs_status oversized(void *context, const vs_request *request, uint8_t *output,
                           size_t capacity, size_t *written, vs_outcome *outcome) {
    (void)context;
    (void)request;
    (void)output;
    *written = capacity + 1;
    *outcome = (vs_outcome){.action = VS_DEGRADED, .has_audit_id = 1, .audit_id = 99,
                            .reason = "Partial data", .effect = "Some data omitted"};
    return VS_OK;
}

static void checkRawService(void) {
    vs_plugin table = {0};
    CHECK(VSExportPlugin(VS_ABI_VERSION, sizeof table, &table, ^{
        return [[VSPlugin alloc] initWithPrepare:nil event:^VSResult *(VSStream *s, VSPhase p, VSServices *scope) {
            (void)s;
            (void)p;
            return [scope invoke:query(@"echo", [NSData data])];
        } invoke:nil cleanup:nil];
    }) == VS_OK);
    vs_services services = {.invoke = oversized};
    vs_stream stream = {.codec = VS_H264, .chroma = 420, .bit_depth = 8};
    vs_outcome outcome = {0};
    CHECK(table.event(table.context, &services, &stream, VS_CONNECTED, &outcome) == VS_CONTRACT);
    CHECK(outcome.action == VS_FAILURE && outcome.has_audit_id == 1 && outcome.audit_id == 99);
    CHECK(table.destroy(table.context, &outcome) == VS_OK);
}

static VSResult *unanswered(void) { return nil; }

static void checkOutcomes(void) {
    // The SDK outcome scenarios plus lossy conversion, exception and cleanup paths.
    __block unsigned cleanups = 0;
    VSPlugin *plugin = [[VSPlugin alloc] initWithPrepare:^VSResult *(VSStream *stream, VSServices *scope) {
        CHECK(!scope);
        VSPlan *plan = [VSPlan new];
        plan.rumblePercent = @25;
        switch (stream.appID) {
            case 1: return [VSResult fulfilled:[VSPlan new]]; // idle
            case 2: return [VSResult fallback:plan reason:@"Profile unavailable"
                                        effect:@"Using a safe limit" auditID:@42];
            case 3: return [VSResult failed:VSStatusFailed reason:@"Backend offline"
                                      effect:@"No profile applied" auditID:@43];
            case 4: return unanswered();
            case 5: return [VSResult fallback:plan reason:@"" effect:@"No change" auditID:nil];
            case 6: return [VSResult failed:VSStatusOK reason:@"Contradiction" effect:@"No change" auditID:nil];
            case 7: return [VSResult degraded:plan reason:@"Limited support"
                                        effect:@"Using reduced amplitude" auditID:nil];
            case 8: plan.rumblePercent = @(UINT64_C(0x100000001)); break;
            case 9: plan.rumblePercent = @1.5; break;
            case 10: plan.preferEncoder = @"abc\0bad"; break;
            case 11: @throw [NSException exceptionWithName:@"private" reason:@"private" userInfo:nil];
            case 12: return [VSResult fallback:plan reason:@"a\nb" effect:@"No change" auditID:nil];
            case 13: return [VSResult fallback:plan reason:@"OK" effect:@"No change" auditID:@(-1)];
            case 14: return [VSResult fallback:plan reason:@"invalid\0reason" effect:@"No change" auditID:@102];
            case 15: plan.rumblePercent = @(-1);
                     return [VSResult fallback:plan reason:@"Alternate" effect:@"No change" auditID:@102];
            default: break;
        }
        return [VSResult fulfilled:plan];
    } event:nil invoke:nil cleanup:^VSResult *{
        ++cleanups;
        return [VSResult failed:VSStatusFailed reason:@"Optional flush failed"
                          effect:@"Closing without a saved profile" auditID:@44];
    }];
    VSHost *host = [[VSHost alloc] initWithPlugin:plugin services:nil error:NULL];
    VSStream *stream = [VSStream new];
    CHECK(host && [[host prepare:stream].value.rumblePercent isEqual:@25]);
    stream.appID = 1;
    CHECK([host prepare:stream].value && ![host prepare:stream].value.rumblePercent);
    stream.appID = 2;
    VSResult<VSPlan *> *fallback = [host prepare:stream];
    CHECK(fallback.action == VSActionFallback && [fallback.auditID isEqual:@42]);
    CHECK([fallback.value.rumblePercent isEqual:@25] && [fallback.effect isEqual:@"Using a safe limit"]);
    stream.appID = 3;
    VSResult *failed = [host prepare:stream];
    CHECK(failed.status == VSStatusFailed && !failed.value && [failed.auditID isEqual:@43]);
    for (unsigned i = 4; i <= 15; ++i) {
        stream.appID = i;
        VSResult *result = [host prepare:stream];
        if (i == 7) {
            CHECK(result.action == VSActionDegraded && result.status == VSStatusOK);
            continue;
        }
        CHECK(!result.value && result.action == VSActionFailure && result.effect.length);
        CHECK(result.status == (i == 11 ? VSStatusFailed : VSStatusContract));
        CHECK(result.reason.length && ![result.reason containsString:@"private"]);
        if (i >= 14) CHECK([result.auditID isEqual:@102]);
    }
    stream.appID = 0;
    CHECK([host notify:VSPhaseActivated stream:stream].status == VSStatusUnsupported);
    CHECK([[host prepare:stream].value.rumblePercent isEqual:@25]); // recovery
    VSResult *cleanup = [host close];
    CHECK(cleanup.status == VSStatusFailed && [cleanup.auditID isEqual:@44] && cleanups == 1);
    CHECK([host close].status == VSStatusOK && cleanups == 1);
}

static vs_status prefixFactory(uint32_t abi, size_t size, vs_plugin *table) {
    CHECK(size >= offsetof(vs_plugin, observe));
    return VSExportPlugin(abi, offsetof(vs_plugin, observe), table, ^{
        return [[VSPlugin alloc] initWithPrepare:nil event:nil invoke:^VSResult *(VSRequest *r) {
            return [VSResult fulfilled:r.data];
        } cleanup:nil];
    });
}

static unsigned retirements;
static vs_status rejectedFactory(uint32_t abi, size_t size, vs_plugin *table) {
    vs_status status = VSExportPlugin(abi, size, table, ^{
        return [[VSPlugin alloc] initWithPrepare:nil event:nil invoke:^VSResult *(VSRequest *r) {
            return [VSResult fulfilled:r.data];
        } cleanup:^{
            ++retirements;
            return [VSResult failed:VSStatusFailed reason:@"Final report unavailable"
                              effect:@"Closed without a report" auditID:@8702];
        }];
    });
    if (status == VS_OK) table->struct_size += sizeof(void *);
    return status;
}

static void checkRejections(void) {
    const char *path = getenv("STREAMING_TEST_REJECTED_PLUGIN");
    __block VSResult *rollback;
    __block VSResult *startup;
    VSLogger logger = ^(VSOperation operation, VSResult *warning) {
        CHECK(!warning.value && warning.reason.length && warning.effect.length);
        if (operation == VSOperationCleanup) {
            CHECK(!rollback && !startup);
            rollback = warning;
        } else {
            CHECK(operation == VSOperationAttach && rollback && !startup);
            startup = warning;
        }
        @throw [NSException exceptionWithName:@"logger" reason:@"dropped" userInfo:nil];
    };
    for (int i = 0; i < (path ? 2 : 1); ++i) {
        rollback = startup = nil;
        NSError *error = nil;
        VSHost *host = i == 0
            ? [[VSHost alloc] initWithFactory:rejectedFactory services:nil logger:logger error:&error]
            : [[VSHost alloc] initWithPluginURL:[NSURL fileURLWithPath:[NSString stringWithUTF8String:path]]
                                       services:nil logger:logger error:&error];
        CHECK(!host && error.code == VSStatusIncompatible && retirements == 1);
        CHECK(startup.status == VSStatusIncompatible && rollback.status == VSStatusFailed);
        CHECK([rollback.auditID isEqual:@8702]);
    }
    // A rejected embedded instance also needs validated diagnostics.
    for (int i = 0; i < 3; ++i) {
        rollback = startup = nil;
        VSPlugin *empty = [[VSPlugin alloc] initWithPrepare:nil event:nil invoke:nil cleanup:^{
            return [VSResult failed:i == 2 ? VSStatusOK : VSStatusFailed
                             reason:i == 0 ? @"" : (i == 1 ? @"private\ntext" : @"private")
                             effect:@"No flush" auditID:@44];
        }];
        CHECK(![[VSHost alloc] initWithPlugin:empty services:nil logger:logger error:NULL]);
        CHECK(startup.status == VSStatusInvalid && rollback.status == VSStatusContract);
        CHECK([rollback.auditID isEqual:@44] && ![rollback.reason containsString:@"private"]);
    }
}

static void checkOwnership(void) {
    VSHost *prefix = [[VSHost alloc] initWithFactory:prefixFactory services:nil logger:nil error:NULL];
    CHECK(prefix && prefix.capabilities == VSCapabilityInvoke);
    CHECK([prefix invoke:query(@"echo", [NSData data])].value && ![prefix close].error);
    __block unsigned releases = 0;
    VSCleanupHandler cleanup = ^VSResult *{
        ++releases;
        @throw [NSException exceptionWithName:@"cleanup" reason:@"private" userInfo:nil];
    };
    NSError *error = nil;
    VSPlugin *empty = [[VSPlugin alloc] initWithPrepare:nil event:nil invoke:nil cleanup:cleanup];
    CHECK(![[VSHost alloc] initWithPlugin:empty services:nil error:&error]);
    CHECK(error.code == VSStatusInvalid && releases == 1);
    vs_plugin table = {0};
    VSPlugin *(^factory)(void) = ^VSPlugin *{ abort(); };
    CHECK(VSExportPlugin(VS_ABI_VERSION + 1, sizeof table, &table, factory) == VS_INCOMPATIBLE);
    CHECK(VSExportPlugin(VS_ABI_VERSION, offsetof(vs_plugin, observe) - 1, &table, factory) == VS_INCOMPATIBLE);
    CHECK(VSExportPlugin(VS_ABI_VERSION, sizeof table - 1, &table, factory) == VS_INCOMPATIBLE);
    CHECK(VSExportPlugin(VS_ABI_VERSION, sizeof table, NULL, factory) == VS_INVALID);
    CHECK(VSExportPlugin(VS_ABI_VERSION, sizeof table, &table, ^VSPlugin *{
        @throw [NSException exceptionWithName:@"startup" reason:@"private" userInfo:nil];
    }) == VS_FAILED && !table.context);
    __weak VSPlugin *weakPlugin;
    @autoreleasepool {
        VSPlugin *plugin = [[VSPlugin alloc] initWithPrepare:nil event:nil invoke:^VSResult *(VSRequest *r) {
            (void)r;
            return [VSResult fulfilled:[NSData data]];
        } cleanup:cleanup];
        weakPlugin = plugin;
        VSHost *host = [[VSHost alloc] initWithPlugin:plugin services:nil error:&error];
        CHECK(host && [host invoke:query(@"empty", [NSData data])].value);
    }
    CHECK(!weakPlugin && releases == 2);
    CHECK(VSExportPlugin(VS_ABI_VERSION, offsetof(vs_plugin, observe), &table, ^{
        return [[VSPlugin alloc] initWithPrepare:nil event:nil invoke:nil
            observe:^VSResult *(VSStream *s, VSMedia *m) { (void)s; (void)m; abort(); }
            cleanup:cleanup];
    }) == VS_INCOMPATIBLE);
    CHECK(!table.context && releases == 3);
}

#if defined(__APPLE__)
static void waitFor(dispatch_semaphore_t step) {
    CHECK(!dispatch_semaphore_wait(step, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC)));
}

static void checkAsync(void) {
    dispatch_queue_t queue = dispatch_queue_create("org.streaming.test", DISPATCH_QUEUE_SERIAL);
    dispatch_semaphore_t entered = dispatch_semaphore_create(0);
    dispatch_semaphore_t resume = dispatch_semaphore_create(0);
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    VSPlugin *plugin = [[VSPlugin alloc] initWithPrepare:^VSResult *(VSStream *stream, VSServices *scope) {
        CHECK(!scope && !NSThread.isMainThread);
        dispatch_semaphore_signal(entered);
        waitFor(resume);
        CHECK(stream.generation == 1);
        VSPlan *plan = [VSPlan new];
        plan.stickDeadzone = @13;
        return [VSResult fulfilled:plan];
    } event:^VSResult *(VSStream *stream, VSPhase phase, VSServices *scope) {
        CHECK(!scope && stream.generation == 2 && phase == VSPhaseConnected);
        return [VSResult fulfilled:nil];
    } invoke:^VSResult *(VSRequest *request) {
        return [VSResult fulfilled:request.data];
    } cleanup:nil];
    VSHost *host = [[VSHost alloc] initWithPlugin:plugin services:nil error:NULL];
    VSStream *stream = [VSStream new];
    stream.generation = 1;
    [host prepare:stream completionQueue:queue completion:^(VSResult<VSPlan *> *result) {
        dispatch_assert_queue(queue);
        CHECK([result.value.stickDeadzone isEqual:@13]);
        dispatch_semaphore_signal(done);
    }];
    waitFor(entered);
    stream.generation = 2;
    [host closeOnQueue:queue completion:^(VSResult<NSNull *> *result) {
        CHECK(result.status == VSStatusBusy);
        dispatch_semaphore_signal(done);
    }];
    waitFor(done);
    dispatch_semaphore_signal(resume);
    waitFor(done);
    [host notify:VSPhaseConnected stream:stream completionQueue:queue completion:^(VSResult<NSNull *> *r) {
        CHECK(r.action == VSActionFulfilled);
        dispatch_semaphore_signal(done);
    }];
    waitFor(done);
    VSRequest *request = query(@"echo", [NSData dataWithBytes:"x" length:1]);
    [host invoke:request completionQueue:queue completion:^(VSResult<NSData *> *result) {
        CHECK([result.value isEqual:request.data]);
        dispatch_semaphore_signal(done);
    }];
    waitFor(done);
    [host closeOnQueue:queue completion:^(VSResult<NSNull *> *result) {
        CHECK(result.action == VSActionFulfilled);
        dispatch_semaphore_signal(done);
    }];
    waitFor(done);
    CHECK([host prepare:stream].status == VSStatusUnavailable);
}
#endif

static void checkSharedOutcomes(NSString *path) {
    __block unsigned warnings = 0;
    VSLogger logger = ^(VSOperation operation, VSResult *warning) {
        ++warnings;
        CHECK(operation == VSOperationPrepare && !warning.value);
        CHECK(warning.reason.length && warning.effect.length);
        @throw [NSException exceptionWithName:@"dropped" reason:@"private" userInfo:nil];
    };
    VSHost *host = [[VSHost alloc] initWithPluginURL:[NSURL fileURLWithPath:path]
                                          services:nil logger:logger error:NULL];
    VSStream *stream = [VSStream new];
    stream.codec = VSCodecAV1;
    stream.generation = UINT64_MAX;
    stream.bitDepth = 10;
    stream.chroma = 444;
    stream.resuming = stream.controller = YES;
    for (unsigned i = 1; i <= 8; ++i) {
        stream.appID = i;
        VSResult<VSPlan *> *result = [host prepare:stream];
        if (i >= 4 && i <= 7) {
            CHECK(!result.value && result.action == VSActionFailure);
            CHECK(result.status == (i == 4 ? VSStatusDenied : VSStatusContract));
            if (i == 4 || i == 6) CHECK([result.auditID isEqual:@(70 + i)]);
            continue;
        }
        CHECK(result.status == VSStatusOK && result.value);
        CHECK(result.action == (i == 3 ? VSActionFallback : VSActionFulfilled));
        if (i == 3) CHECK([result.auditID isEqual:@73]);
        if (i == 2) CHECK(!result.value.stickDeadzone && !result.value.invertLeftY);
        else {
            CHECK([result.value.stickDeadzone isEqual:@0] && [result.value.invertLeftY isEqual:@NO]);
            CHECK([result.value.preferEncoder isEqual:@"fixture/test"]);
        }
    }
    CHECK(warnings == 5 && ![host close].error);
}

int main(int argc, const char **argv) {
    @autoreleasepool {
        CHECK(argc >= 2);
        const char *outcomes = getenv("STREAMING_TEST_OUTCOMES_PLUGIN");
        if (outcomes) checkSharedOutcomes([NSString stringWithUTF8String:outcomes]);
#if defined(__APPLE__)
        checkAsync();
#endif
        checkOwnership();
        checkRejections();
        checkServices();
        checkRawService();
        checkOutcomes();
        for (int i = 1; i < argc; ++i)
            checkDynamic([NSString stringWithUTF8String:argv[i]]);
        puts("Objective-C host and plugin conformance passed");
    }
}
