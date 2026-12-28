# Streaming for Android

The AAR provides the [Java and Kotlin host and plugin APIs](../jvm/README.md), a JNI bridge, and [C and C++ headers](../include/) through [Prefab](https://developer.android.com/build/native-dependencies). It supports Android API 26 and up on arm64-v8a, armeabi-v7a, x86 and x86_64. The runtime is linked into `libstreaming_portable_jni.so`. Applications need no Rust toolchain to consume it.

## Use the AAR

Unpack the local Maven archive into `streaming-repo` beside your Gradle settings file. If you built it locally, use the generated `build/repo` directory instead. In `settings.gradle.kts`, add the directory to your dependency repositories.

```kotlin
dependencyResolutionManagement {
    repositories {
        maven { url = uri("streaming-repo") }
        google()
        mavenCentral()
    }
}
```

In the app's `build.gradle.kts` add the library.

```kotlin
dependencies {
    implementation("org.streaming.portable:streaming:1.0.0")
}
```

The local Maven repository includes dependency metadata and sources. If using the standalone AAR directly, put it in the app's `libs` directory, use `implementation(files("libs/streaming-release.aar"))` and include `org.jetbrains.kotlin:kotlin-stdlib:2.1.21` yourself.

## Embed a plugin

```kotlin
import org.streaming.portable.sdk.*

val profile = plugin {
    onPrepare { _, _ -> Reply.fulfilled(streamPlan(stickDeadzone = 4096)) }
    onEvent { _, _ -> Reply.acknowledged() }
}
profile.withHost { host ->
    val stream = streamInfo(17, 1, 1920, 1080, 60) { controller(true) }
    val plan = host.prepare(stream).value
    check(plan.stickDeadzone == 4096)
    host.event(stream, Phase.CONNECTED)
}
```

The host decides which recommendations are allowed. Use a separate handle for each instance. The Java equivalent is `try (Host host = Host.attach(plugin)) { ... }`. A trusted native plugin bundled with the app can also use `Host.open` with its absolute installed library or APK entry path. The plugin executes inside the application with its identity and permissions. Only load known bundled code for the current ABI. Never source a plugin path from a stream request or user-supplied download.

### Observe an Android surface

After host authorization and producer synchronization, call `host.observeHardwareBuffer(stream, sequence, timestampNs, buffer)` in Kotlin, or `AndroidMedia.observeHardwareBuffer(host, stream, sequence, timestampNs, buffer)` in Java. Keep the original buffer open and unchanged until return. The helper takes a temporary [NDK reference](https://developer.android.com/ndk/reference/group/a-hardware-buffer) and releases it even if a callback fails.

An observer can read a single-layer unprotected RGBA_8888, RGBA_FP16 or RGBA_1010102 buffer. Use `media.withHardwareBuffer { buffer -> ... }` in Kotlin or `AndroidMedia.withHardwareBuffer(media, buffer -> { ... })` in Java when `media.storage` is `Media.Storage.AHARDWAREBUFFER`. This requires a trusted host supplying a valid, live native AHardwareBuffer. Finish all reads inside the callback and respect the buffer's usage flags. The borrowed view closes on return. Other formats and storage types require their own compatible read path.

### Use a C++ host

In the app's Gradle Android block, enable `buildFeatures { prefab = true }`. AGP 8.9 may package the same JNI library twice via Prefab and the AAR. The [check app](check/build.gradle) selects one copy with `packaging.jniLibs.pickFirsts += "**/libstreaming_portable_jni.so"` and verifies it byte for byte against the AAR.

```cmake
find_package(streaming REQUIRED CONFIG)
target_compile_features(my_host PRIVATE cxx_std_17)
target_link_libraries(my_host PRIVATE streaming::streaming_portable_jni)
```

Include `streaming_portable.hpp` and `streaming_portable_jni.h`. To run a Java or Kotlin plugin from C++, use `vs_java_plugin` and `Host::attach_raw` as in [check.cpp](check/check.cpp). The calling thread must be able to resolve application classes. Close the host before shutting down the VM.

## Build and verify from source

Use Gradle 8.14.3, JDK 17 or 21, the Android 35 SDK and Build Tools 35.0.0, NDK 27.0.12077973, CMake 3.22.1 and Rust with the four Android targets. Select another compatible NDK using `-PndkVersion=...`. Set `ANDROID_HOME` to your SDK root. From this directory run the following commands.

```sh
rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android
gradle publishReleasePublicationToSdkRepository lintRelease
gradle -p check assembleRelease
python3 check/verify.py
```

The publish task writes only to the local `build/repo` directory. Use `gradle assembleRelease` for just `build/outputs/aar/streaming-release.aar`. The separate R8 release app consumes the Maven artifact and builds the same [C fixture](../tests/session_plugin.c) as the desktop hosts. The package check verifies all four architectures, identical runtime bytes, required classes and headers, and [16 KiB alignment](https://developer.android.com/guide/practices/page-sizes) for direct loading.

Run the unsigned check APK with ART in an Android test environment. For example, with the APK at `/data/local/tmp/check.apk` on an arm64 Android 13 test system, use the following shell command. Substitute the matching ABI and VM on other systems.

```sh
apk=/data/local/tmp/check.apk
libs="$apk!/lib/arm64-v8a"
dalvikvm64 -Xcheck:jni -Djava.library.path="$libs" -cp "$apk" \
    org.streaming.portable.check.Check "$libs/libcheck_plugin.so"
```

The Kotlin and C++ hosts open the same C plugin concurrently and verify their session events stay independent. The check also exercises Java media observation. It verifies lifecycle replies, a scoped service, diagnostic failure, recovery and cleanup. The optional `--hardware` argument additionally requires a framework-initialized VM and working Android graphics allocator. It verifies that callback failure closes the borrowed Java view while the original HardwareBuffer remains usable.
