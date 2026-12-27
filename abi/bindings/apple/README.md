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
