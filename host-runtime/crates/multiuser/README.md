# Windows multiseat support

`streaming-host-multiuser` supplies the Windows account, desktop, gamepad and
per-player pacing implementation for the host runtime's `multiuser` feature.
The application chooses which modes to enable and packages the companion
programs. The plugin checks the authenticated player binding and the Windows
session before assigning a controller.

## Private controller lifecycle

The private and independent desktop providers each create one
`streaming_host_services::retained_gamepad::SinglePlayer` per authorized
controller resource. Clone it for the application and input hooks; do not
share it across desktops. The application hook can reserve the controller
before launch. Only the permission-checked input hook delivers events.

The SDK owns the worker, ordered input queue, feedback gate and handoff.
The provider supplies a `Backend` for the selected channel: establish a
rumble baseline on attach, translate and pace device reports, and send a
neutral report on park. A failed park retires the worker instead of handing
held input to the next stream. Never fall back to the console device.

For managed VHF, the SDK supplies a launch hint through `ProviderContext`.
The worker requests a supported model, never a device ID or Windows identity.
In automatic mode a player-one PlayStation mask selects DualShock 4; an
explicit DualSense selection uses that profile if the driver supports it.
Without a hint the original desktop defaults apply. The application retains
its selection across reconnect and controller reset. The fixed-size private
report covers ordinary buttons, sticks, triggers and rumble, not motion,
touch or USB audio haptics.

## Managed desktop helper

Use [`run_seat_for`](src/seat.rs) from a separate Windows GUI-subsystem executable.
Pass the same trusted project constant used for the host's Windows
`Application.state_folder`. The helper starts independently of the host and
uses this name for the player's log directory and Windows logon audit origin.
The eight-byte Windows token source uses the first eight bytes, padded with
zeros for shorter names. Existing callers of `run_seat()` use `streaming-host`.
Each project rotates its own `isolated-desktop.log` to `isolated-desktop.previous.log`.

It dispatches the logon helper and forwards a managed worker launch to the
installed host. The caller can propagate startup failures directly.

```rust
#![windows_subsystem = "windows"]

fn main() -> std::io::Result<()> {
    const PROJECT: &str = "Example Host";
    streaming_host_multiuser::run_seat_for(PROJECT)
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

With the dedicated `Sunshine-Idd` listener enabled, the elevated controller
allows the verified managed player SID to sign in without administrator or
Remote Desktop Users membership. During sign-in it grants the local remote
interactive logon right and query/logon/connect on that listener only. The
logon right itself is machine-wide. Keep the listener firewall blocks in place.
The controller removes only its additions when the session is established or
startup fails. Named accounts and the standard listener are not provisioned.
After a forced controller termination during sign-in, check the player SID for
residual grants before retrying. Run `windows/Test-SeatAccess.ps1` in Windows
PowerShell to test ACL handling without changing machine policy.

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
