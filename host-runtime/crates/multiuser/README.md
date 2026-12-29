# Windows multiseat support

`streaming-host-multiuser` supplies the Windows account, desktop, gamepad and
per-player pacing implementation for the host runtime's `multiuser` feature.
The application chooses which modes to enable and packages the companion
programs. The plugin checks the authenticated player binding and the Windows
session before assigning a controller.

## Managed desktop helper

Use [`run_seat`](src/seat.rs) from a separate Windows GUI-subsystem executable.
It dispatches the logon helper and forwards a managed worker launch to the
installed host. The caller can propagate startup failures directly.

```rust
#![windows_subsystem = "windows"]

fn main() -> std::io::Result<()> {
    streaming_host_multiuser::run_seat()
}
```

The [managed-seat package](../../../modules/seat-helpers/src/lib.rs) defines
the installed filenames and the trusted directory for each component. Its
version 1 deployment uses `amaterasu-seat.exe`, `vibeshine-core.exe` and
`Amaterasu-Worker.ps1`. Keep those names, account prefixes and interprocess
channel names in sync with the installed controller and signed helpers.
Renaming the application alone does not migrate a managed-seat deployment.

Package the [controller script](windows/ManagedSeatController.ps1) with
[ManagedSeatController.cs](windows/ManagedSeatController.cs) and
[ChildDesktop.cs](windows/ChildDesktop.cs). The optional
[remote display provider](windows/ManagedDisplay/README.md) is built separately.
The distribution supplies its own launcher and installation policy.

## Build and test

Run from the SDK root in a Windows x64 environment.

```powershell
cargo test --manifest-path host-runtime/Cargo.toml --locked -p streaming-host-multiuser --lib
cargo build --manifest-path host-runtime/Cargo.toml --locked -p streaming-host-multiuser --example multiuser-check
cargo build --manifest-path host-runtime/Cargo.toml --locked --release -p streaming-host-multiuser --example seat_pacing
```

The [live tests](src/tests/live.rs) need separate interactive Windows sessions
and the corresponding drivers. See [Session XInput](session-xinput/README.md)
for the opt-in application runtime and [NOTICES.txt](NOTICES.txt) for driver
ABI attribution.
