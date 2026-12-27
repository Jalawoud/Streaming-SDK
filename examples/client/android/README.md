# Standalone Android player

The Android and desktop players use the same [crate](../Cargo.toml). The [Rust binding](../../../abi/bindings/rust/README.md) calls the embedded C ABI in both builds. SDLActivity calls [`SDL_main`](main.rs), which initializes the SDK with the app's private files directory, plays 60 H.264 frames from memory and returns. The offline example requests no permissions and includes no host or pairing data.

## Build an unsigned APK

On Linux x86-64, prepare the [native dependencies](../../../runtime/android/README.md) and the Rust `aarch64-linux-android` target. Use a JDK with `javac` and `jar` on PATH. Set `ANDROID_HOME` to an Android SDK with platform 35 and Build Tools 35.0.0. Set `ANDROID_NDK_HOME` to the NDK. From the SDK root, run

```bash
deps=$(mktemp -d)
bash runtime/android/build-deps.sh "$deps"
source "$deps/env.sh"
bash examples/client/android/build-apk.sh "$deps/standalone-unsigned.apk"
```

If you already built the dependencies, reuse their `env.sh`. `ANDROID_API` sets the minimum API when building the dependencies and is carried through to the APK. The default is 26 and the example targets 35. The build checks the packaged manifest and 16 KiB ZIP alignment. It leaves signing and installation to the app owner.

## Embed in an app

Include the SDL Java sources and native libraries from the same build. On SDL's main thread, [open the client](../src/lib.rs) with `"android":true` and a unique app ID. The SDK checks that an SDLActivity is present and uses the activity's private storage. Omit `bundled_plugins` for the built-in providers or provide the absolute path of an app-owned native bundle. Keep a single client alive for the process.

Pass the asset bytes to `play_fixture_bytes`. For a networked player, declare the required permissions and follow the [client API](../../../abi/client.md) for pairing and authenticated selection. To disconnect while playback is blocking, open a separate client with `{"cancellation":true}` on the control thread and call `stop`.

A native loader check cannot exercise Android's activity lifecycle. On a device, verify the moving pattern, app exit, restart and background transitions. Test audio and gamepads in a live session. For screen sharing from Android, use the separate [host integration](../../../host/android.md).
