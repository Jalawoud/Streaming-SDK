# Native desktop UI

`streaming-desktop` is a standalone Rust SDK module for **trusted** hosts or
clients. It has no dependency on either media stack. This is local operator UI,
not the ABI `desktop` capture domain, a remote client command or a grant to an
isolated plugin. The [host adapter](../../host-runtime/src/desktop.rs) shows
how to run the two independent facilities together.

| Platform | Tray (`tray` module via ldtray) | `Notifications` |
| --- | --- | --- |
| Windows 10/11 | Shell_NotifyIcon and native popup menu | WinRT ToastGeneric, buttons and text input. Registers a display name for the supplied AppUserModelID under HKCU. Uses in-process handlers only. |
| Linux | libdbus, StatusNotifierItem and dbusmenu | Session bus `org.freedesktop.Notifications`; negotiates `actions` and `inline-reply` (e.g. Plasma). Daemons without either still get title and body. |
| macOS | NSStatusItem / AppKit | UserNotifications categories, actions and UNTextInputNotificationAction. Requires an app bundle, permission and exclusive use of the center delegate. |

Build a `tray::TrayConfig` from an RGBA `Icon`, tooltip and `Menu` with
stable nonzero `MenuItem` IDs. Keep `Tray::run` on the main thread and use its
`TrayHandle` from a worker to change icons, menus and tooltips and call `quit`.
Route `Event::Menu` by ID. Do not run a second AppKit event loop. For rich
notifications use `Notifications`, not the compatibility balloon on a tray handle.

```rust,no_run
use streaming_desktop::{Notification, Notifications, TextInput, Response};
let mut center = Notifications::open("Example.Host", "Example")?;
let id = center.show(Notification {
    title: "New device", body: "Open the console to review this device.",
    actions: &["Review"],
    input: Some(TextInput { placeholder: "Device name", submit: "Continue" }),
})?;
// In the same worker's periodic event loop:
if let Some((request, response)) = center.poll() {
    match response {
        Response::Activated | Response::Action(0) => { /* open the local view */ }
        Response::Reply(draft) => { /* validate as untrusted text for request */ }
        _ => {}
    }
}
// When the device disappears or the application deadline expires:
center.close(id);
# Ok::<(), streaming_desktop::Error>(())
```

Use a synchronous worker (on Windows, one available for MTA initialization;
on Linux, outside any Tokio runtime). Submit up to three buttons and one
text field. `capabilities()` reports supported controls, not delivery or user
consent. OS settings may suppress alerts. Supply a useful fallback action and
plain text body. Do not ask for passwords or PINs. Match the returned ID,
revalidate context and require ordinary authorization for sensitive changes.
One response retires the ID. Close stale notices explicitly: OS dismissal is
not guaranteed. At most 32 notices may be outstanding. Dropping the center
retires them, including native subscriptions and callback handles.

From the SDK root:

```sh
cargo test --locked --manifest-path modules/desktop/Cargo.toml
cargo build --locked --manifest-path host-runtime/Cargo.toml --features desktop-shell
dbus-run-session -- python3 host-runtime/tests/desktop.py host-runtime/target/debug/streaming-host
```

The last command is Linux-only and uses a disposable portable profile. For
native qualification, start the desktop host, check activation and right-click,
initiate a pairing, reply and cancel it, verify stale clicks have no effect,
mute notices, and close the tray without stopping the host. Test notification
permission denied as well as granted. Do not restart a production stream.
