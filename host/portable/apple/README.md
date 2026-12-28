# StreamingPortable for macOS

Use the same package to host a plugin or publish one. Both XCFrameworks support
Apple silicon and Intel on macOS 12 or later.

| Product | Use | Import |
| --- | --- | --- |
| CStreamingPortable | C runtime and Objective-C wrappers | `#import <CStreamingPortable/CStreamingPortable.h>` |
| CStreamingPortable with the bundled headers | C++17 wrappers | `#include <streaming_portable.hpp>` |
| StreamingPortable | Swift wrappers and their CStreamingPortable dependency | `import StreamingPortable` |

## Use the built package

In Xcode, add the package directory as a local dependency. Select the product for
your language. Embed the shared frameworks once in the app. Code loaded into the
same process should use those same framework copies. Include both frameworks if
any loaded plugin uses Swift. Sign embedded code under your app's distribution
policy. Building plugins into the app is also supported.

The package manifest uses Swift tools 5.9. The prebuilt frameworks were
tested with Xcode 27.3 and Apple Swift 6.4.4. If your compiler cannot read
the Swift module interface, rebuild the package with your Xcode toolchain.

The Swift command-line example exercises a separate consuming package. From the
built package directory, run the following command. The linker flags let the tool
find the frameworks SwiftPM places beside its executable.

```sh
swift run --package-path Examples/SessionTool \
  -Xlinker -rpath -Xlinker @executable_path SessionTool
```

The example reports a deadzone of 4096 and a rumble limit of 50 percent.
For a dynamically loaded plugin, build `swift build --product SwiftController`.
The library appears in the directory printed by `swift build --show-bin-path`.

## Load a controller plugin in C++

Run these commands from the built package directory. The host links the
shared C framework. A C++ plugin exports its own C entry point using the
bundled headers. Both examples use C++17 with exceptions enabled.

```sh
frameworks="$PWD/CStreamingPortable.xcframework/macos-arm64_x86_64"
xcrun clang++ -std=c++17 -Iinclude -dynamiclib Examples/Controller.cpp -o Controller.dylib
xcrun clang++ -std=c++17 -Iinclude -F"$frameworks" -framework CStreamingPortable \
  -Xlinker -rpath -Xlinker "$frameworks" Examples/Host.cpp -o Host
./Host "$PWD/Controller.dylib"
```

The example prints `Deadzone 4096`. The same executable can load the C,
Objective-C and Swift controller plugins built for the same architecture.
For a Swift plugin, add the matching `StreamingPortable.xcframework` slice to the
host's framework runpaths.

## Host a plugin in Objective-C

This example registers a controller preference in the app itself.

```objc
#import <CStreamingPortable/CStreamingPortable.h>

VSPlugin *plugin = [[VSPlugin alloc]
    initWithPrepare:^VSResult *(VSStream *stream, VSServices *services) {
        VSPlan *plan = [VSPlan new];
        if (stream.controller) plan.stickDeadzone = @4096;
        return [VSResult fulfilled:plan];
    } event:nil invoke:nil cleanup:nil];

NSError *error = nil;
VSHost *host = [[VSHost alloc] initWithPlugin:plugin services:nil error:&error];
if (!host) {
    NSLog(@"%@", error.localizedDescription);
    return;
}
VSStream *stream = [VSStream new];
stream.sessionID = 1;
stream.generation = 1;
stream.controller = YES;
VSResult<VSPlan *> *reply = [host prepare:stream];
if (!reply.error && reply.value.stickDeadzone)
    NSLog(@"Proposed deadzone %@", reply.value.stickDeadzone);
[host close];
```

For a trusted library use `initWithPluginURL:services:logger:error:` with a local
file URL. For a linked C factory use `initWithFactory:services:logger:error:`.
If the host rejects a plugin instance, the logger receives any cleanup warning
and its audit ID before the startup diagnostic. The caller receives the
original startup error.
The Objective-C dynamic plugin in `Controller.m` exports `streaming_plugin_v1`
through `VSExportPlugin`. The factory creates fresh state on every registration.
A session-only plugin accepts the original v1 table prefix. A media observer
requires the extended table.

Native plugins and their dependencies run with the host's privileges. Only
load libraries selected by trusted policy. The host checks each callback in
`capabilities` and decides which operations and streams to share. A plan may
suggest settings. The host applies valid suggestions subject to device grants
and its own policy. A missing preference preserves the current value. Explicit
zero and false remain distinguishable. Only the host can reject or end a stream.

## Callbacks, diagnostics and cleanup

- Keep callbacks bounded. They run synchronously and may move between threads.
  Objective-C also offers completion blocks on a chosen queue for prepare,
  event, invoke and close. Swift has corresponding async methods. One pending
  asynchronous operation is allowed per host. Concurrent calls can report busy.
- Return a result on every callback. Use a fulfilled empty plan for an ordinary
  idle response. Provide a concise, log-safe reason and effect for fallback,
  degradation or failure. Preserve any audit ID. The optional logger receives
  diagnostics without payloads. A dropped diagnostic leaves the result intact.
- `VSRequest` carries an interface ID, major version, operation and up to 1 MiB
  of data. Check the exact method and grants in both directions. A host can
  supply a service handler to a plugin. Use `VSServices` only on the calling
  thread before the prepare or event handler returns.
- Finish outstanding calls before closing. A busy close may be retried.
  An executed cleanup consumes the registration even on failure. Cleanup warnings
  never override an earlier result. Avoid retaining the host inside its own
  blocks. The library image stays resident until process exit.

## Observe media

Only pass explicitly authorized media. `VSMedia` accepts coded video, Opus,
CPU planes and native surfaces. `[VSMedia pixelBuffer:buffer]` retains a
supported Core Video buffer on the host. Pass it to `observe:stream:` when
ready. In an observer, use `withPixelBuffer:`, `withBytes:` or `withHandle:`
for synchronous, read-only access. The framework copies descriptors and borrows
the actual storage. The host must keep all inputs stable through the callback.
Finish all reads before returning. Never retain or release borrowed resources,
queue later work against them, or change media delivery on observation failure.
For DMA-BUF, honor the modifier and acquire fence before reading.

## Build and test from SDK source

With full Xcode, Swift and a Rust toolchain containing the
`aarch64-apple-darwin` and `x86_64-apple-darwin` targets, run these commands
from `portable/apple`. Use a fresh output directory.

```sh
./package.sh /tmp/StreamingPortable-macOS
./test.sh /tmp/StreamingPortable-macOS
```

Running `./test.sh` alone builds a temporary package. The suite checks both
directions of plugin interoperability, the shared malformed-reply scenarios,
thread and callback lifetimes, Core Video access, and a separate SwiftPM client.
