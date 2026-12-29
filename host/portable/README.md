# Portable Streaming SDK

For independent packages on Linux and Windows x64, use the [isolated session adapter](session/isolated-session.md) or a separately approved [media worker](session/isolated-media.md). Repackage supported native binaries without changing the v1 ABI.

A host loads a trusted library or attaches a plugin already linked into the application. A plugin exports a factory and keeps its own state. The [C header](include/streaming_portable.h) defines both roles. The runtime is implemented in Rust. A C or C++ plugin can compile with just the headers, and consumers of the packaged runtime do not need Cargo.

**Build a plugin once per target OS, architecture and ABI.** The original C++ Streaming and Streaming 2 can use the same library on a matching target. The plugin's runtime dependencies must also be installed. For example, a Linux JVM plugin needs its JDK, JNI adapter and managed classes. Android applications normally bundle their native code or attach a managed plugin.

For the complete application SDK, use the [common C API and bindings](../../abi/README.md).
Its [portable domain](../../abi/portable.md) can load or attach these plugins.
The bindings below provide the dedicated v1 plugin factory and host interface.

## Choose a binding

| Binding | Host entry | Plugin entry | Package or example |
| --- | --- | --- | --- |
| [C](include/streaming_portable.h) | `vs_open`, `vs_create`, `vs_attach` | `streaming_plugin_v1` | [CMake](build.md), [session plugin](tests/session_plugin.c), [media host](tests/media_host.c) |
| [C++17](cpp/README.md) | `streaming::Host` | `streaming::Hooks` | [Header-only bindings](include/streaming_portable.hpp), [Windows](windows/README.md) |
| [Rust](rust.md) | `bindings::Host` | `Plugin`, `export_plugin!` | [Cargo](Cargo.toml), [existing SessionHooks](session/export.md) |
| [Swift](swift/README.md) | `PluginHost` | `Plugin` | [SwiftPM](swift/Package.swift), [macOS frameworks](apple/README.md) |
| [Objective-C](apple/README.md) | `VSHost` | `VSPlugin` | [Framework headers](apple/include/StreamingPortableObjC.h) |
| [Java and Kotlin](jvm/README.md) | `Host.open`, `Host.attach` | `Plugin`, Kotlin `plugin { }` | [Android AAR](android/README.md), [desktop JNI example](examples/jvm/README.md) |

## What crosses the boundary

- **Session preparation** sends negotiated stream information and returns optional preferences. Omitted fields preserve the host's choices. The host decides which preferences to apply to enabled devices and eligible encoders.
- **Notifications** identify the session, PLAY generation and phase. The callback ordering and precise lifecycle coverage depend on the host. Consumers should tolerate skipped notifications and distinguish a resumed generation from the original launch.
- **Services** carry a versioned interface ID, method name and up to 1 MiB of bytes each way in the native adapter. The signed session adapter limits each request and response to 16,383 bytes. A host can invoke a plugin method or lend a service to a prepare or event callback. Check identity, major version and the operation grant before dispatch. The library supplies no ambient broker, network, device or file capabilities.
- **Media** requires a separate grant for each of raw encoder input, coded video and Opus. Start with [isolated copies](session/isolated-media.md) for a signed portable observer. A fresh worker receives bounded CPU samples or encoded packets. The [trusted media adapter](session/media.md) borrows host memory and native handles synchronously. Complete all reads and device synchronization during the callback. Never retain a pointer or close a borrowed handle. Registering a session alone enables no media callbacks.

The dedicated v1 factory covers these contracts. Use the common C API for [encoders](../../abi/encoder.md), [desktop management](../../abi/desktop.md) and [client providers](../../abi/native.md). A native library, an isolated worker executable and a Rust trait object have different loading requirements. Use the [Rust adapter](session/export.md) to expose existing session hooks. Use the signed worker broker for a package that needs process isolation, permission review or live revocation.

## Lifetime and failure rules

Load only operator-approved, write-protected code and dependencies. Native plugins run with the process's full privileges. Even a failed ABI check can follow execution of a library constructor. Never derive a library path from client data. A native crash can end the host process.

A successful factory transfers one fresh context to the host. Static attachment transfers it on success only. The runtime copies the table and keeps each loaded image resident because managed runtimes can retain type metadata. Close every instance once, then restart the process to replace a loaded binary. The factory checks the major and available table size before writing. Session-only plugins can implement the v1 prefix ending at `destroy`. A plugin requiring observation must check for the full table. Unknown future tail fields belong to the newer caller.

Use `vs_create` for a linked factory or `vs_open_with_rollback` for a dynamic library when you want diagnostics during failed registration. Both functions report a cleanup warning separately if a plugin creates an instance and supplies an unusable table. A factory that itself fails still owns and cleans up its partially initialized state. A dynamic module must export its own factory. Linking a dependency that implements a factory is insufficient.

Serialize callbacks per instance. Use independent instances for concurrent sources. The runtime rejects recursive dispatch. The owner must stop intake before closing and ensure no other thread can use the handle after close. Native callbacks run synchronously. Use supervised threads and bound waits in any host with launch or retirement deadlines. Busy, failed or late plugins cannot decide whether a stream starts or ends.

A caller checks the status and the operation's own outcome together. Successful callbacks explicitly fulfill the request or explain a degradation or fallback. Failures carry a reason and effect. Preserve audit receipts and send changed outcomes to the scoped host logger. A logging failure does not change the result. Discard unconfirmed results and keep unrelated providers eligible. Cleanup failures are warnings only. Do not unwind exceptions or panics through a C frame.

## Verify an implementation

From this directory, run `cargo fetch --manifest-path ../Cargo.toml --locked` once for the SDK 0.7 adapter dependencies, then `tools/verify-linux.sh`. Set `STREAMING_BUILD_JVM=ON` to include desktop JNI. See the platform guides for additional tests. Consumer builds use checked-in declarations. After editing the C types, regenerate [the Rust layouts](src/raw.rs) with [bindgen](tools/generate-ffi.sh).

For a cross-host test, build the original host's `test_component_portable_session` with this SDK and the Streaming 2 `streaming-core` library test executable. Pass their paths and one or more trusted controller fixtures to [check-hosts.py](tools/check-hosts.py). It checks the actual stick and rumble effects and verifies the file hash before and after each process. Add `--events` for fixtures that implement `example.session/1 phase`. Use `--media` with the observer fixture to check both hosts and the software H.264 output in Streaming 2.

```sh
tools/check-hosts.py --legacy "$LEGACY_TEST" --v2 "$V2_TEST" --events \
  --media build/verify/native/libstreaming_media_plugin.so \
  build/verify/native/libstreaming_c_plugin.so \
  build/verify/native/libstreaming_cpp_plugin.so \
  build/verify/rust/debug/examples/librust_session_plugin.so
```
