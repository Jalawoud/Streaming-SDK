# Java and Kotlin plugins for a native Linux host

[JavaController.java](JavaController.java) and [KotlinController.kt](KotlinController.kt)
offer the same controller settings and last-phase query as the [C example](../../tests/session_plugin.c).
Each factory returns a new managed instance. The host can load either shared library
through the ordinary C ABI, with no Java-specific code in the host.

## Try it

Use a nonprivileged desktop account with a Linux HotSpot JDK 21, Kotlin 2.1,
Rust, CMake and C/C++ compilers. Run from the portable SDK directory.

```sh
out=$(mktemp -d)
examples/jvm/build.sh "$out"
```

The script builds the SDK and both examples, runs the C and C++ host tests
against each library, and prints their checksums. Set `KOTLINC_EXECUTABLE`
to the compiler path if needed. Set `CHECK_JNI=1` at build time to enable
HotSpot's extra JNI checks.

Pass either `$out/libJavaController.so` or `$out/libKotlinController.so` to a
trusted test host. For example, with the legacy and Streaming 2 test binaries
already built, run the same plugin in both processes.

```sh
export STREAMING_TEST_PORTABLE_PLUGIN="$out/libKotlinController.so"
"$LEGACY_SESSION_TEST" --gtest_filter='PortableSession.SharedPlugin*'
"$V2_CORE_TEST" portable_plugin_ --ignored --nocapture
```

The controller profile proposes a deadzone of 4096, inverted right Y and 50%
rumble. The host decides whether to apply each preference. The
`example.session/1` method `phase` accepts an empty request and returns
one byte, initially zero, scoped to the current plugin instance.

## Runtime requirements

- Keep the build directory and JDK in their original locations. The entry
  libraries share `libcontroller_vm.so`, JNI, the SDK JARs, Java classes and
  Kotlin JAR. The script pins absolute paths for these dependencies.
- Use only trusted code and a controlled process environment. Never point a
  privileged service at these development artifacts. The example rejects
  `JAVA_TOOL_OPTIONS`, `_JAVA_OPTIONS` and `JDK_JAVA_OPTIONS`. An in-process
  VM and all loaded code share the host's privileges and signal environment.
- Load libraries at host startup, before requesting a stream. A cold JVM can
  take longer than a session's preparation budget. Hosts keep their normal
  settings if a callback is late.
- Both libraries share a single process-lifetime JVM. Closing a plugin releases
  its managed references. The VM remains resident until the process exits.
  Restart the host to change classes or retry failed VM startup.
- For a host that already owns a JVM, use [vs_java_plugin](../../jvm/include/streaming_portable_jni.h)
  or `Host.attach` directly. Android apps should use the [AAR](../../android/).
