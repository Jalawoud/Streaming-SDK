# Standalone player

The [desktop player](src/main.rs) and [Android activity](android/README.md)
open the same [client endpoint](../../abi/client.md) with the application's
own profile. The [Rust binding](../../abi/bindings/rust/README.md) calls the
C ABI. The runtime is linked into the application with the `client` feature.

Install the [native dependencies](../../runtime/README.md#run-without-an-application-checkout),
then run these commands from the SDK root.

```sh
cargo build --locked --manifest-path examples/client/Cargo.toml
examples/client/target/debug/standalone-client sample
examples/client/target/debug/standalone-client play runtime/assets/sweep-720p.h264au
examples/client/target/debug/standalone-client browse
```

The player dispatches audio workers before opening its interactive command
loop. Use `browse --resolve` for network discovery, `status ADDRESS` for
pairing state and `library ADDRESS` for an authenticated app list. For
`watch ADDRESS ID`, the player fetches a catalog and passes its generation
and the opaque app ID back to the same endpoint. The SDK retains that
catalog during selection. Other commands, including pairing, go through
the runtime's `main` method. Run `--help` for the full SDK command set.

## Verify locally on Linux

Run these checks from the SDK root after building the player. They use
disposable profiles. The first checks offline decoding, pacing, frame repair
and draw plugins. The second checks pairing state and library access against
a local HTTPS peer. The third needs an X11 display or Xvfb and verifies
`watch` with an alternate provider, including rejection of an unknown app.
On a Wayland desktop with presentation feedback, append `--wayland` to the
last command.

```sh
sh examples/client/smoke.sh
python3 -B runtime/tests/test-client-protocol.py
python3 -B runtime/tests/test-stream-providers.py
```
