# Java and Kotlin bindings

The [host](src/main/java/org/streaming/portable/sdk/Host.java) can load an approved native plugin or own an embedded [Java plugin](src/main/java/org/streaming/portable/sdk/Plugin.java) or [Kotlin plugin](src/main/kotlin/org/streaming/portable/sdk/Streaming.kt). Both directions go through the [portable C ABI](../include/streaming_portable.h). These plugins run with the process's privileges. Only load code you trust.

## Build on desktop

From the SDK root, use a JDK with JNI headers and Java 8 targeting support, CMake, Rust and a C compiler. Tests also need C++. The Kotlin bindings build when CMake finds `kotlinc`. Set `-DKOTLINC_EXECUTABLE=/path/to/kotlinc` to select it explicitly. The conformance suite runs on JDK 21 and Kotlin 2.1.21.

```sh
cmake -S portable -B build -DSTREAMING_BUILD_JVM=ON -DCMAKE_BUILD_TYPE=Release
cmake --build build --config Release
ctest --test-dir build -C Release -R 'java|kotlin|jvm' --output-on-failure
cmake --install build --config Release --prefix "$PWD/sdk"
```

Put `share/java/streaming-host-sdk.jar` on the class path. For Kotlin add `streaming-host-sdk-kt.jar` and the Kotlin standard library. Point `java.library.path` at the installed `streaming_portable_jni` library's directory, usually `lib` on Unix or `bin` on Windows. By default the JNI library embeds the portable runtime. A shared build also needs `streaming_portable` on the OS library search path. Include the DLL directory in `PATH` on Windows.

Android applications use the [AAR](../android/), which includes JNI and the managed API. Keep the AAR's shrinker rules when repackaging the bindings.

[JavaHost.java](examples/JavaHost.java) and [KotlinHost.kt](examples/KotlinHost.kt) each run a native controller profile and then their own managed plugin. Pass the trusted fixture's absolute path as the only program argument.

## Host a native plugin in Java

This example uses the [controller fixture](../tests/session_plugin.c). The host decides which recommendations it can honor.

```java
import org.streaming.portable.sdk.*;

StreamInfo stream = StreamInfo.builder(7, 1, 1920, 1080, 60).controller(true).build();
try (Host host = Host.open(approvedAbsolutePath)) {
    StreamPlan plan = host.prepare(stream).getValue();
    Integer deadzone = plan.getStickDeadzone();
    host.event(stream, Phase.CONNECTED);
    Request phase = new Request("example.session", 1, "phase", new byte[0]);
    byte[] response = host.invoke(phase).getValue();
}
```

A null plan property preserves the host's choice, including when `false` or zero is a valid explicit preference. The 64-bit session ID, generation, bitrate, timestamps, handles and audit IDs preserve their unsigned bit patterns in Java `long`. Use `Long.toUnsignedString` for decimal formatting.

## Write an embedded plugin

In Java, override only the operations you provide. The SDK inspects these methods when attaching the plugin. You can override `getCapabilities()` to advertise a subset.

```java
Plugin controller = new Plugin() {
    @Override public Reply<StreamPlan> prepare(StreamInfo stream, Services services) {
        return Reply.fulfilled(StreamPlan.builder()
                .stickDeadzone(4096).rumblePercent(50).invertRightY(true).build());
    }
};
try (Host host = Host.attach(controller)) {
    StreamPlan plan = host.prepare(stream).getValue();
}
```

The Kotlin builder advertises only registered handlers. Use `withHost` or `Host.open(path).use` for automatic cleanup.

```kotlin
import org.streaming.portable.sdk.*

val controller = plugin {
    onPrepare { _, _ ->
        Reply.fulfilled(streamPlan(stickDeadzone = 4096, rumblePercent = 50, invertRightY = true))
    }
    onEvent { stream, phase, _ ->
        if (phase == Phase.CONNECTED) println(stream.sessionId)
        Reply.acknowledged()
    }
}
controller.withHost { host ->
    val stream = streamInfo(7, 1, 1920, 1080, 60) { controller(true) }
    val plan = host.prepare(stream).value
    host.event(stream, Phase.CONNECTED)
}
```

For a C or C++ application with an existing VM, [`vs_java_plugin`](include/streaming_portable_jni.h) converts a Java or Kotlin `Plugin` object into a native table. Call it from a thread whose class loader sees the SDK. Pass the table to `vs_attach` and call the table's destroy callback on failed attachment. The bridge holds a global reference and attaches native callback threads to the VM as needed. Close all handles before shutting down the VM. The [native host test](src/test/c/native_host.c) demonstrates this path. For a host that loads a native module, see the [JVM entry example](../examples/jvm/).

## Calls, diagnostics and cleanup

- One host handle owns one plugin instance. After successful attachment let the host close it. Calls run synchronously and can move between threads. Overlapping dispatch returns `BUSY`. Calling `close()` retires the handle immediately and defers cleanup until an active callback returns. Keep work bounded and use a host-owned worker when callbacks could block a streaming thread.
- `prepare` and `event` optionally accept a `Services` callback. The plugin receives it only during that call on that thread. Each recipient must check the interface, major version, operation and grants before dispatching. Requests and replies carry up to 1 MiB each. The binding copies these bytes.
- Return `Reply.fulfilled` for a result, `Reply.acknowledged()` for an event or observation, or `Reply.fallback` or `Reply.degraded` for changed behavior. Explain the cause and effect with single-line, log-safe text of at most 255 UTF-8 bytes each. Carry any audit ID with `withAuditId`. A local failure uses `SdkException` with a status, reason, effect and optional audit ID. Unexpected exceptions become a generic failure.
- Pass a warning sink to `Host.open(path, sink)` to receive startup rollback warnings even when loading fails. The original startup status remains on the exception. `Host.onWarning` can replace the sink on a running instance. A throwing diagnostic sink cannot replace an operation's result. Cleanup consumes the handle even when a plugin fails. Only the host can refuse or end a stream.

## Observe media

Explicitly authorize media access before calling `host.observe`. The `OBSERVE` capability indicates an installed callback. It does not convey permission. Use [`Media`](src/main/java/org/streaming/portable/sdk/Media.java) for raw planes, coded video or Opus. Supply direct buffers with the desired position and limit. CPU bytes stay in place during dispatch. A single JVM plane can span at most `Integer.MAX_VALUE` bytes.

An observer can call `plane.read(index)` or explicitly copy a range with `plane.copyTo`. Borrowed planes expire at callback return and reject reads from another thread. Keep buffers unchanged and native resources valid until the callback completes. Never retain, close or modify a borrowed native handle. A DMA-BUF consumer must honor modifiers and wait for any acquire fence. The binding transports descriptors for DMA-BUF, D3D11, CVPixelBuffer and AHardwareBuffer. Device access and synchronization remain platform responsibilities.

The [Java](src/test/java/org/streaming/portable/sdk/Conformance.java) and [Kotlin](src/test/kotlin/org/streaming/portable/sdk/KotlinConformance.kt) tests exercise dispatch, scoped reads and cleanup. Native descriptor tests use sentinel handles without accessing devices.
