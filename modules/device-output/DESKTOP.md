# Windows desktop input

The signed `host.input.desktop` module handles keyboard, mouse button, relative
motion and wheel output. Both Amaterasu input adapters keep physical key checks,
viewer ownership, session permissions and release bookkeeping. A desktop retains
one provider until its last viewer and all held controls are released.

Build the reference DLL from the SDK's `modules` workspace on Windows.

```sh
cargo build --release -p streaming-host-device-output --example desktop_input
```

Publish `target/release/examples/desktop_input.dll` with the SDK
[publisher](../publish.py) and the `desktop-input/1` contract. Match the target
and bundled version reported by the host's `modules list`. Configure an
operator-pinned `host.input.desktop` source following the
[module guide](../README.md). A native publisher has the privileges of the host.

Third-party implementations export the C function in
[desktop_input.h](desktop_input.h). The host validates accepted counts and
never retries a partial injection through a second backend. Verification or
loading failure at attachment selects the bundled provider and logs a warning.

On Linux the [ABI test](tests/desktop.rs) signs and loads a C test provider,
checks acknowledgements and keeps an existing route alive across rollback.
It sends no real desktop input. Native Windows device behavior needs an
interactive Windows test.
