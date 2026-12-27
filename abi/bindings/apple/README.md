# Swift and Objective-C

Link the same C runtime as your application. From this directory, run
`./test.sh /path/to/runtime-directory` on macOS with Xcode or Linux with
Swift 5.9 or newer. macOS tests both bindings. Linux also runs the Objective-C
tests when GNUstep Base is installed and `GNUSTEP_OBJC_INCLUDE` points to
the directory containing the GNU runtime's `objc/` headers.

Set `STREAMING_VECTORS` to a shared TSV conformance file to test each row
on a fresh endpoint in both languages. Each nonempty row contains five
literal fields in order of domain, configuration, method, input and expected
output. The tests compare bytes without re-encoding JSON.

For a standalone package, run
`./package.sh /path/to/runtime-directory /path/to/new-package` from the
checkout. Run `./test.sh` in the resulting package. The package includes
the native library for the build platform and architecture. Its runtime
dependencies must be installed. Add the package to SwiftPM as a local
dependency and select the `Streaming` product or, on macOS,
`StreamingObjC`. Add its `lib` directory to the library search path and
supply a runtime search path or bundle the dynamic library with your app.
The package does not require Cargo.

```swift
import Foundation
import Streaming

let bytes = try StreamingEndpoint.withEndpoint("bridge") { endpoint in
    try endpoint.call("echo", Data([0, 255, 42]))
}
```

```objc
#import <StreamingObjC/StreamingObjC.h>

NSError *error = nil;
STStreamingEndpoint *endpoint = [[STStreamingEndpoint alloc]
    initWithDomain:@"bridge" config:[NSData data] peer:nil error:&error];
if (endpoint) {
    NSData *reply = [endpoint callMethod:@"echo" input:payload error:&error];
    NSError *closeError = nil;
    BOOL closed = [endpoint closeWithError:&closeError];
    // Check reply and closed separately.
}
```

Pass each domain's configuration and method payloads as bytes. For JSON,
encode UTF-8 using Foundation. Empty configuration selects `{}`. Responses
are independent copies. SDK error codes and diagnostics surface as
`StreamingError` or `NSError` in `STStreamingErrorDomain`. A thrown
`StreamingError` or returned SDK-domain error propagates its nonzero code to
the caller. Other failures use the generic failed status.

Use one thread from open through explicit close. Avoid suspension or dispatch
to another thread while the endpoint is open. Prefer `withEndpoint` in Swift.
If the domain requires a provider, pass a Swift `@Sendable` closure or an
object implementing `STStreamingPeer` at open. The SDK retains that registration
until it releases the last reference. Callbacks can run concurrently on other
threads and must return synchronously. Avoid capturing the endpoint strongly
or calling back into the active endpoint. The tests cover binary callback
arguments, registration lifetime, error propagation and the state file API.

## Native resources and callback scope

`bindBytes` in Swift and `bindBytes:name:error:` in Objective-C install
an independent copy under the given name with kind `bytes`. Reuse the name to
replace the slot, or remove it with `unbind` or `unbind:error:`. The SDK
retains existing pins while in use. A failed bind preserves the old value.

Only trusted native code may supply an address through `unsafeBindNative` or
`unsafeBindAddress:length:owner:name:kind:error:`. Keep a strong owner of the
actual allocation, object or device resource. Its type, alignment, byte count,
synchronization and validity must match the domain. An opaque handle uses
length zero. Final release can occur on another thread after endpoint close.
Never derive an address or owner from an untrusted request. Never supply a
pointer borrowed from a temporary buffer.

In a peer callback, use `viewBytes` or `viewBytes:error:` to copy a granted
byte view. For an opaque view, use `withUnsafeNativeView` in Swift or
`unsafeReadView:kind:reader:error:` in Objective-C. Finish all access in the
callback. Never save, rebind, transfer or close a borrowed address. Call
`service` or `service:input:error:` to invoke a granted service on that same
thread. Both views and services expire when the peer returns.

```swift
let echoed = try StreamingEndpoint.withEndpoint("bridge", peer: { _, _ in
    let bytes = try StreamingEndpoint.viewBytes("payload")
    return try StreamingEndpoint.service("echo", bytes)
}) { endpoint in
    try endpoint.call("scoped", Data([0, 255, 42]))
}
```

## Sharing state across threads

Call `share` or `share:error:` on an idle endpoint to get an opaque
`StreamingShared` or `STStreamingShared`. Pass that object in the `services`
array when opening a fresh endpoint, including on a different thread. The
source can close before the new open. The receiving endpoint retains its
selected services, so the caller can release the exported object after open.
Only export named capabilities to trusted consumers. No peer registration is
transferred.

```swift
let store = try StreamingEndpoint.withEndpoint("bridge") { source in
    _ = try source.call("set", Data([0, 255]))
    return try source.share("store")
}
let saved = try StreamingEndpoint.withEndpoint("bridge", services: [store]) {
    try $0.call("get")
}
```

## Presentation

Use `StreamingPresentation.present(hook:downstream:)` in Swift or
`+[STStreamingEndpoint presentWithHook:downstream:]` in Objective-C. Hold
the frame in your application. Within the hook call `next()` or
`[next submit]` once to submit it, or return skipped. The hook may inspect
and override the downstream result. Accepted is 1, skipped is 0 and errors
are negative. A second submission returns used. A call after the hook
returns fails with invalid. Swift throws and Objective-C exceptions become
failed. Keep the underlying error in the calling language for diagnosis.
