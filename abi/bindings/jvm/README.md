# Java and Kotlin

Both languages call the same JNI library. It uses `streaming_sdk.h` and links to
`libstreaming_abi`. Domain availability follows the loaded runtime's features.
Use `bridge` with method `domains` to list them.

Build with JDK 11 or later and CMake 3.24 or later. Set
`KOTLINC_EXECUTABLE` when the Kotlin compiler is outside PATH. From this directory
on Linux, after building the SDK with Cargo, run

```sh
cmake -S . -B build -DSTREAMING_ABI_LIBRARY="$PWD/../../target/debug/libstreaming_abi.so"
cmake --build build
ctest --test-dir build --output-on-failure
```

Ship `streaming.jar`, the JNI library and its SDK dependency. Kotlin extensions
also need `streaming-kt.jar` and the Kotlin standard library. Make the JNI
library available on `java.library.path` and the SDK on the platform's native
loader search path. On Windows put the SDK DLL on PATH. For a Cargo MSVC
build, pass `streaming_abi.dll.lib` to CMake or use automatic discovery,
which prefers this import library over Cargo's static `streaming_abi.lib`.
The build checks JNI declarations against javac.
CTest exercises both languages with JNI checks enabled when kotlinc is present.
Set `STREAMING_VECTORS` to an absolute path to the SDK conformance TSV before
running CTest to exercise the same byte-for-byte fixtures in both state tests.

```java
import com.vibeshine.streaming.Endpoint;

try (Endpoint state = Endpoint.open("state")) {
    String files = state.callJson("files.list", "{\"area\":\"temporary\"}");
}
```

```kotlin
import com.vibeshine.streaming.*

val reply = withEndpoint("bridge", peer = { _, input -> input.reversedArray() }) {
    it("invoke", byteArrayOf(0, -1, 42))
}
```

Use `Endpoint.open(domain, configBytes, peer)` for any configured provider.
Call `call(method, inputBytes)` for binary data, including empty arrays. JNI
copies the bytes across the boundary, preserving embedded NUL. Use
`callJson` only for methods with JSON input and output. Reentry fails with
`Endpoint.BUSY`.

Open, use and close each endpoint on the same **platform thread**. A Java
virtual thread can resume on a different native thread, so both `open` and
`openShared` reject it with `IllegalStateException` before creating a native
handle. When using virtual threads or Kotlin coroutines, run the entire
endpoint lifetime on a dedicated platform thread, including the close in
try-with-resources or `withEndpoint`.

A registered peer stays reachable until the SDK releases its last reference.
Its method can run on native worker threads concurrently. Return a non-null
byte array, or throw `Endpoint.Failure(status, message)` to preserve the
diagnostic and status. Other thrown exceptions become a generic
`Endpoint.FAILED`. The callback must finish synchronously.

Override the optional `Peer.released()` method for final cleanup with either
`open` or `openShared`. Each retained registration receives one notification,
even if a later step of opening fails. A rejection before retain is silent.
The callback can run on any thread, before open returns, during runtime
retirement or after close. JNI discards exceptions from this notification.

## Resource ownership and callback scope

`bindBytes(name, data)` makes a stable copy, replacing any existing binding.
`unbind(name)` removes it. A peer can copy a granted view with
`Endpoint.viewBytes(name)` and call a granted reverse service with
`Endpoint.service(method, input)`. Each lookup requires the current callback
thread. Returning from that callback ends its grants.

```kotlin
withEndpoint("bridge", peer = { _, input ->
    val payload = Endpoint.viewBytes("payload")
    check(payload.contentEquals(input))
    Endpoint.service("echo", payload)
}) { endpoint ->
    val bytes = byteArrayOf(0, -1)
    endpoint.bindBytes("blob", bytes)
    check(endpoint.callJson("resource", "blob") == "2")
    check(endpoint("scoped", bytes).contentEquals(bytes))
    endpoint.unbind("blob")
}
```

Only trusted host integrations should call `bindTrustedBuffer`,
`bindTrustedNative` or `withTrustedNativeView`. Choose the exact documented
kind and object layout. Never obtain an address, owner or capability from
request data. Length is in bytes, with zero for opaque handles.
`bindTrustedBuffer` lends the remaining range of a direct buffer.
`bindTrustedNative` takes an address and a Java owner that keeps the entire
object and its code alive. JNI retains a global reference until the SDK
releases the last registration, possibly on a worker after replacement or
endpoint close. The owner must guarantee bounds, alignment, synchronization
and validity throughout that lifetime. A buffer whose external allocation can
be freed independently needs its own lifetime management. Borrowed views
must finish all work inside the visitor. Never save or transfer a borrowed
address, bind it elsewhere or free it.

For deterministic cleanup, pass a final `Runnable` to either trusted bind
method. The SDK calls it once per retained registration when the last native
pin drops, with the owner still reachable. A validation failure before retain
does not call it. Unbinding, replacing or closing can trigger the callback
immediately, or a worker may release the resource later. Keep the callback
thread-safe and short. Avoid reentering the endpoint. JNI discards exceptions
from the callback. If several registrations share an allocation, wait for all
of them before freeing it.

```kotlin
val released = java.util.concurrent.CountDownLatch(1)
val buffer = java.nio.ByteBuffer.allocateDirect(4096)
withEndpoint("bridge") { endpoint ->
    endpoint.bindTrustedBuffer("blob", "bytes", buffer) { released.countDown() }
}
released.await() // The buffer can now be reused.
```

## Shared services and presentation

Use `share(name)` on the source thread. A shared capability can outlive its
source. Close it on any thread when finished opening endpoints. An open in
progress retains it independently. Only services supplied explicitly to
`openShared` are available to that endpoint. The Kotlin equivalents are
`withService` and `withSharedEndpoint`.

```java
try (Endpoint source = Endpoint.open("bridge");
     Endpoint.Shared store = source.share("store");
     Endpoint sink = Endpoint.openShared("bridge", new byte[0], null, store)) {
    source.call("set", new byte[]{7});
    byte[] value = sink.call("get", new byte[0]);
}
```

`Endpoint.present(hook, downstream)` and Kotlin's `presentFrame` execute
synchronously with the frame held by the application. The hook can skip,
call downstream once, inspect its status or override it. Further calls return
`PRESENT_USED`. An expired continuation or a call on another thread returns
`PRESENT_INVALID`. JNI translates thrown exceptions to `PRESENT_FAILED`.
Application-specific negative codes pass through unchanged.

```kotlin
val status = presentFrame({ next -> next() }) { Endpoint.PRESENT_ACCEPTED }
```

## Android

Add `src/main/java` and `src/main/kotlin` to a Java 8 compatible Android module
(API 19 or later for the Java binding), and apply `consumer-rules.pro` for R8.
Use the NDK CMake toolchain with this CMakeLists file, passing an Android build
of the shared SDK for the selected ABI as `STREAMING_ABI_LIBRARY`. Package
both native libraries for each target ABI. The NDK supplies JNI headers and
Gradle compiles the Java and Kotlin sources. Desktop JDK discovery is skipped
when targeting Android. A desktop SDK binary cannot be loaded on Android.
