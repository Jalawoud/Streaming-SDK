# Streaming host runtime

`streaming-host-runtime` runs the desktop host service. It owns discovery,
pairing, the local console API, application launch, stream negotiation,
capture, encoding, audio, input, worker cleanup and shutdown. Applications
supply their identity, web UI, distribution policy and packaging.

## Run the standalone host

From the SDK root, build the [standalone executable](src/main.rs) and
[operator CLI](crates/module-state/src/main.rs) with the SDK lockfile.

```sh
cargo build --locked --manifest-path host-runtime/Cargo.toml --workspace
host-runtime/target/debug/streaming-host --version
host-runtime/target/debug/streaming-host modules list
```

The service needs a writable database path and a web root containing
`index.html`. Use this loopback-only example to check discovery. The sample
page is a placeholder for a distribution's console. It has no pairing UI.

```sh
state=$(mktemp -d)
printf '%s\n' '<title>Streaming Host</title>' > "$state/index.html"
STREAMING_WEB_DIR="$state" host-runtime/target/debug/streaming-host serve "$state/host.db" --init-port 47989
```

Use the HTTP port printed at startup to read `/serverinfo` on 127.0.0.1.
Ctrl+C stops the service. Reuse the same database to preserve the identity
and approved devices. `--init-port` sets the initial port for a new database.
Supplying peer IPv4 addresses or `--lan` enables network listening. Configure
the local administrator account and pairing UI before allowing LAN access.

## Embed the service

Add the runtime to a Rust executable with the SDK checked out under `sdk/`.

```toml
[dependencies]
streaming-host-runtime = { path = "sdk/host-runtime" }
```

```rust
use streaming_host_runtime::{Application, Error};

fn main() -> Result<(), Error> {
    Application {
        id: "studio",
        name: "Studio",
        version: env!("CARGO_PKG_VERSION"),
        state_folder: "studio",
        web_root: concat!(env!("CARGO_MANIFEST_DIR"), "/web/dist"),
        ..Application::default()
    }.run()
}
```

Call `run` once, on the main thread, before starting workers. It manages
process-wide priority, signals and logging. `run_with_args` accepts trusted
command arguments without the executable name. It has the same authority
as the CLI. Use a separate process for each independent service.

- `id` is a lowercase DNS label up to 30 bytes. The console may serve
  `/<id>.webmanifest` and `/<id>/` assets on the restricted phone listener.
  The `api` prefix is reserved.
- `name` supplies the initial host and certificate name. `previous_names`
  lists exact historical factory names to migrate. Other saved names and
  existing certificates are preserved.
- `STREAMING_WEB_DIR` overrides `web_root`. The application ships the UI.
  Browser integration tests can select a built consumer checkout through
  `STREAMING_TEST_APP_ROOT`.
- `channels` accepts an optional embedded update channel document.
  `state_folder` selects one per-user directory for its update records.
  An operator's `STREAMING_MODULES` takes precedence. See
  [module distribution](../modules/README.md).
- `user_service` optionally names a Linux systemd user unit. The service
  launcher must specify the same unit in `VIBESHINE_USER_SERVICE` to
  enable the corresponding console actions.

## Build choices

All four features are enabled by default. Disable defaults to select them
individually. Platform constraints still apply.

| Feature | Provides |
| --- | --- |
| `bundled` | Built-in Apollo protocol provider |
| `desktop-text` | Desktop text redirection and grants |
| `session-menu` | Built-in remote session menu |
| `multiuser` | [Linux private desktops](crates/linux-seat/README.md) and [Windows managed seats](crates/multiuser/README.md) |

The SDK includes [Windows capture](crates/windows-capture/README.md),
gamepad report handling and the [Proton limiter hook](proton/).
The application packages platform helpers and drivers. Installed helper
filenames, versioned exports, protocol fields, stored owner IDs and legacy
environment variables retain their deployed spellings for compatibility.

The process entry point is a Rust API. For a custom service loop, see the
[host provider SDK](../host/README.md), [host plugin manager](../host-plugins/README.md)
and [language bindings](../abi/README.md). The runtime uses the existing
host ABI and worker contracts.

## Validate

```sh
cargo test --locked --manifest-path host-runtime/Cargo.toml --workspace --all-features
cargo test --locked --manifest-path host-runtime/Cargo.toml -p streaming-host-runtime --no-default-features
python3 -B host-runtime/tests/loopback.py host-runtime/target/debug/streaming-host "Streaming Host"
python3 scripts/check-boundaries.py
```

Linux worker tests use Bubblewrap, FFmpeg and OpenSSL. Device-specific
and browser tests have separate fixtures and are opt-in.

## Desktop operator provider

Enable `desktop-shell` on `streaming-host-runtime` to use the
[native desktop SDK](../modules/desktop). This feature is opt-in for an
embedder. Call `desktop::select(Some(provider))` once before running to replace
`desktop::bundled`, or `desktop::select(None)` to omit it. The callback receives
current and previous snapshots and returns a tray view and notices. Menu commands
are typed, not arbitrary commands or URLs. No UI starts for a discovery-only
listener, a greeter, Linux root, or a profile with `system_tray` off at listener
startup. Runtime shutdown and rebind retire the old UI. Supervised hosts omit
Quit. The service's maintenance timer continues with or without a desktop.

The bundled policy expects console routes `/`, `/library`, `/plugins` and
`/pair`. An optional `#ticket=N&name=...` fragment on `/pair` is an untrusted
suggestion for a still-pending ticket. Never approve a ticket from the fragment.
Older consoles can ignore it. The authenticated session status route uses the
same PLAY/retained-application observations as the tray.
