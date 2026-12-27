# Java and Kotlin

Both languages call the same JNI library. It links to `streaming.h` and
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
loader search path. On Windows pass the import library to CMake and put
the SDK DLL on PATH. The build checks JNI declarations against javac.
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
`callJson` only for methods with JSON input and output. The endpoint belongs
to the opening thread. Use try-with-resources or `withEndpoint` and keep
coroutines on that thread. Reentry fails with `Endpoint.BUSY`.

A registered peer stays reachable until the SDK releases its last reference.
Its method can run on native worker threads concurrently. Return a non-null
byte array, or throw `Endpoint.Failure(status, message)` to preserve the
diagnostic and status. Other thrown exceptions become a generic
`Endpoint.FAILED`. The callback must finish synchronously.

## Android

Add `src/main/java` and `src/main/kotlin` to a Java 8 compatible Android module
(API 19 or later for the Java binding), and apply `consumer-rules.pro` for R8.
Use the NDK CMake toolchain with this CMakeLists file, passing an Android build
of the shared SDK for the selected ABI as `STREAMING_ABI_LIBRARY`. Package
both native libraries for each target ABI. The NDK supplies JNI headers and
Gradle compiles the Java and Kotlin sources. Desktop JDK discovery is skipped
when targeting Android. A desktop SDK binary cannot be loaded on Android.
