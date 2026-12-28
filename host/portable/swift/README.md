# Swift host and plugin SDK

Use the `StreamingPortable` product from Swift 5.9 or later. Both roles use the [same C ABI](../include/streaming_portable.h). The SDK accepts embedded Swift plugins, statically linked C factories, and trusted native libraries built for the host platform and architecture.

## Build

For macOS 12 or newer, use the [Apple package](../apple/). Its shared frameworks keep the Swift host and dynamically loaded Swift plugins on the same class definitions. On macOS, `./test.sh` runs the Apple package test suite.

For a Linux source build, keep `portable/swift` alongside `portable/include`. The package imports the C header directly. Run the following command in `portable/swift` with Swift, Cargo and a C compiler on the path.

```sh
./test.sh
```

This builds a static runtime in `.build/check/lib`, runs XCTest against the C session, outcome and media fixtures and a Swift plugin, and loads the Swift plugin from a separate C host. Pass a build directory as the first argument for out-of-tree builds. Set `STREAMING_TEST_C_PLUGIN` to an absolute path to test a prebuilt equivalent of the [shared session fixture](../tests/session_plugin.c). The shared library also needs the matching Swift runtime available at load time.

To use the source package locally, add `.package(name: "StreamingPortable", path: "../Streaming-SDK/host/portable/swift")` to the consuming package's dependencies and `.product(name: "StreamingPortable", package: "StreamingPortable")` to the target's dependencies. Link the native runtime built by the script with `swift build -Xlinker "-L$SDK/portable/swift/.build/check/lib"`, where `SDK` is the absolute SDK root.

## Embed or load a plugin

```swift
import StreamingPortable

let plugin = Plugin(
    prepare: { stream, _ in
        guard stream.controller else { return Reply(StreamPlan()) }
        return Reply(StreamPlan(rumblePercent: 50, stickDeadzone: 4096))
    },
    onEvent: { event, _ in
        if event.phase == .connected { print("Stream connected") }
        return .fulfilled
    })

let host = try PluginHost(plugin: plugin, logger: { operation, warning in
    print(operation, warning)
})
defer { _ = try? host.close() }

let stream = StreamInfo(
    sessionID: 1, generation: 1, appID: 42,
    width: 1920, height: 1080, fps: 60, bitrateBps: 15_000_000, controller: true)
let reply = try host.prepare(stream)
print(reply.value.stickDeadzone as Any)
try host.send(.init(.connected, stream: stream))
```

For a dynamic plugin use `try PluginHost(absolutePath: trustedPath)`. For a linked C provider use `try PluginHost(factory: entry)`. A native library runs with the host's privileges. Only open code and dependencies approved by the host operator. The loader keeps images resident for the process lifetime. Closing releases the instance. Restart the process to switch images.

Check `host.capabilities.contains(.prepare)` before calling an optional operation. Review every plan against device permissions and host policy. An absent field preserves the current behavior. Explicit zero and false are valid preferences. Only the host decides whether a stream can start or continue.

The same methods support `try await` for prepare, event delivery, method calls and close. The host admits one asynchronous operation at a time. A competing call may throw `.busy`. Cancellation before admission skips ordinary operations. An admitted call runs to completion, and cleanup still runs from a cancelled task. The callbacks are synchronous and can move between threads. Keep them bounded, avoid reentering the same host and use a separate registration per instance. Close after outstanding operations finish. A cleanup error consumes the instance and should be logged independently of any prior result. ARC also closes an unretained instance.

## Publish a Swift library

See the [SwiftController example](Examples/SwiftController/SwiftController.swift) and its SwiftPM dynamic library product. Its single C entry point calls `Plugin.export` to check the requested ABI and table size before creating the registration. A session-only plugin accepts both the original v1 table and the extended media table. An observer requires the extended table. The factory owns rollback if creation throws.

For both linked and loaded factories, the runtime rejects a table that claims more space than the caller provided. If a successful factory transfers an unusable registration, the host destroys that instance once. A rollback warning reaches the logger with its own audit receipt. Initialization still throws the original attachment error.

## Methods and services

A plugin's `invoke` closure receives a `Request` and returns `Reply<Data>`. A host can provide a separate `services` closure with the same signature. Prepare and event callbacks receive this service as a nonescaping closure. Use it only on the callback thread. Both recipients must check the interface ID, major version, operation and their own grants. Avoid forwarding a request to another provider by default. Requests and replies are bounded by `Request.maximumBytes`.

```swift
import Foundation
import StreamingPortable

func readPhase(from host: PluginHost) async throws -> Reply<Data> {
    let request = Request("example.session", major: 1, operation: "phase")
    return try await host.invoke(request, capacity: 1)
}
```

Return `.fulfilled` for normal completion or idle. Attach `.fallback` or `.degraded` to a successful reply when the result has changed. Throw a `StreamingError` for a failed operation. Provide a log-safe single-line reason and effect of up to 255 UTF-8 bytes each and preserve any audit ID. Other thrown errors are redacted. A throwing logger cannot replace the operation result.

## Observe media

Enable observation only for approved providers. Use `host.observe(_:for:data:stride:)` to pass an Opus packet, coded video packet or single-plane CPU frame. Use `host.observe(_:for:planes:)` for multiple planes and native descriptors. Keep all source allocations and resources live throughout the synchronous call. Check the [media layout rules](../include/streaming_portable.h) for stride, pixel format, handle and fence requirements.

```swift
import StreamingPortable

let observer = Plugin(observe: { _, info, visit in
    guard case .codedVideo = info.kind else { return .fulfilled }
    var length = 0
    try visit { plane in length += plane.bytes.count }
    print("Coded bytes", length)
    return .fulfilled
})
```

A visit borrows an `UnsafeMediaPlane`. Its bytes, handles and fences are valid only during the visit. Never store them, close them, modify the source or queue work that uses them later. Honor acquire fences and modifiers before reading DMA-BUF surfaces. No media is serialized by this binding.

On Apple platforms, `host.observe(pixelBuffer, for: stream, sequence: 7)` passes an existing `CVPixelBuffer`. Use `Plugin(observe: Plugin.pixelBuffers { stream, info, buffer in ... })` to receive that same ready-to-read buffer synchronously. The adapter maps BGRA, RGBA, half-float RGBA, I420, NV12 and P010. Unsupported pixel formats return an operation error without changing stream authority.
