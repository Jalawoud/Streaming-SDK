// A separate instance owns each registration's phase, even for one loaded image.
#if __has_include(<CStreamingPortable/CStreamingPortable.h>)
#import <CStreamingPortable/CStreamingPortable.h>
#else
#import "StreamingPortableObjC.h"
#endif

VS_EXPORT vs_status streaming_plugin_v1(uint32_t abi, size_t size, vs_plugin *table) {
    return VSExportPlugin(abi, size, table, ^{
        __block uint8_t lastPhase = 0;
        return [[VSPlugin alloc] initWithPrepare:^VSResult *(VSStream *stream, VSServices *services) {
            (void)stream;
            (void)services;
            VSPlan *plan = [VSPlan new];
            plan.stickDeadzone = @4096;
            plan.invertRightY = @YES;
            plan.rumblePercent = @50;
            return [VSResult fulfilled:plan];
        } event:^VSResult *(VSStream *stream, VSPhase phase, VSServices *services) {
            (void)stream;
            (void)services;
            lastPhase = (uint8_t)phase;
            return [VSResult fulfilled:nil];
        } invoke:^VSResult *(VSRequest *request) {
            if (![request.interfaceID isEqualToString:@"example.session"] || request.major != 1 ||
                ![request.operation isEqualToString:@"phase"])
                return [VSResult failed:VSStatusUnsupported reason:@"Only example.session/1 phase is available"
                                  effect:@"No other method was called" auditID:nil];
            if (request.data.length)
                return [VSResult failed:VSStatusInvalid reason:@"The phase request requires an empty payload"
                                  effect:@"No phase was returned" auditID:nil];
            return [VSResult fulfilled:[NSData dataWithBytes:&lastPhase length:1]];
        } cleanup:nil];
    });
}
