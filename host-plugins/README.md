# Add plugins to an existing host

See [assigned workers](assigned.md) for isolated capture, desktop pixels, GPU selection, processing and library providers.

Open [`managers`](../abi/managers.md#host) through the
[shared C API](../abi/README.md) or a language binding. Keep your capture
devices, frame types, encoder, input handling, session decisions and
transport. Only trusted host code receives the manager and database.
Plugins implement [provider interfaces](../host/README.md) or scoped callbacks.

For pixel changes in a signed User worker, see [processing selected CPU frames](cpu-processor.md).

## Review permission combinations

Show only pairs present in the selected grants for one worker. Require separate
confirmation for network sending with file reads, video frames, encoded video,
stream audio or protected records, and for saving protected records to files.
The host checks named senders and the legacy network grant.

Show a warning without collecting consent IDs for file reads plus writes,
media plus file writes, network sending plus peer edits, and media or protected
records plus event publication. Topic subscribers receive only the permitted
event payload. Metadata observers and pointer sensitivity plans do not grant
screen contents or arbitrary input. Host policy may impose stricter rules.

A new matching confirmation rule returns the approval to pending review.
Warnings alone preserve approval. A fresh decision must include all matching
confirmation IDs and no others.

## Link the host manager

The [standalone host](../examples/host-plugins/README.md) uses the
[Rust binding](../abi/bindings/rust/README.md) and embeds the library that
provides the C symbols. The dependencies below assume a checkout at `sdk/`.
If your app uses a Cargo workspace, add the checkout to its `exclude` list.

```toml
[dependencies]
streaming-sdk = { path = "sdk/abi/bindings/rust", features = ["embedded"] }
streaming-abi = { path = "sdk/abi", default-features = false, features = ["host-managers"] }
```

Use the `extern crate streaming_abi as _` import once to link the provider.
Make calls with `streaming_sdk::Endpoint`, as in the
[manager setup](../examples/host-plugins/src/lib.rs).

For a **prebuilt shared library**, use only the `streaming-sdk` dependency
with its default features. Omit the embedded provider import. Point
`STREAMING_ABI_LIB_DIR` at the library directory for linking and add it
to the platform loader's search path at runtime. To build this profile
from the SDK root, run

```sh
cargo build --locked --manifest-path abi/Cargo.toml --no-default-features --features host-managers
```

The same build supports [C and C++](#c-and-c-hosts) and the other bindings.
Add `host-modules` for the optional platform providers. The
`streaming-host-plugins` crate implements the Rust contracts in the provider
examples below.

## Wrap or replace a call

The [standalone host](../examples/host-plugins/src/main.rs) wraps capture
while keeping its own buffers, encoders and TCP connection.

1. Open `managers` with a peer and trusted configuration such as
   `{"kind":"host","database":"/private/app/plugins.db"}`. Create the
   private parent directory first.
2. Call `operation.register` once per definition. Register the original
   operation ID and its decorators and replacements. Use `set_enabled`
   and `operation.select` with the revision the operator reviewed.
3. Call `operation.open` for a stream and inspect `operation.status` for
   the selected provider and any skipped decorators. For concurrent streams,
   [share the definitions](../abi/managers.md#shared-owners) as `operations`
   and open a separate endpoint with `{"kind":"operations"}` and its own
   application peer on each worker. The registration peer must handle
   concurrent plugin callbacks.
4. Pass each request to `operation.call`. The example sends a frame index
   and the selected callback writes into an application buffer. Discard
   partial output on failure. Inspect `operation.last` for the decision.
   Finish with `operation.close`, then close the endpoint on its owner thread.

Use [framed replies](../abi/managers.md#framed-replies-and-opaque-application-items)
to distinguish idle from delivery. An [around decorator](../abi/managers.md#around-decorators)
can call the scoped `operation.next` service once and inspect its outcome.

### Typed Rust provider implementation

The underlying operation builder accepts application types. This example
keeps an existing bitrate function.

```rust,no_run
use streaming_host_plugins::{Error, Manager, operation::Next, sdk::outcome::Decision};

fn stream(manager: &Manager, mut choose_rate: impl FnMut(u32) -> u32) -> Result<(), Error> {
    // Register once during startup. The operation ID names the app's implementation.
    let mut rate = manager.operation::<u32, u32>("app.rate", "Bitrate");
    rate.decorate("app.limit", "Rate limit", [], |_, _| {
        Ok(|request: &mut u32, next: Next<'_, u32, u32>, _: &mut Decision| {
            let proposed = next.call(request)?;
            Ok(proposed.min(35_000))
        })
    })?;
    rate.replace("app.economy", "Economy", [], |_, _| {
        Ok(|request: &mut u32, d: &mut Decision| d.fulfill(Ok(*request / 2)))
    })?;
    let rate = rate.register()?;

    // Open once per stream. The callback can borrow the app's live state.
    let mut policy = rate.bind(|request| Ok(choose_rate(*request)))?;
    let mut requested_kbps = 40_000;
    let selected_kbps = policy.call(&mut requested_kbps)?.result;
    // Use selected_kbps in the existing encoder.
    Ok(())
}
```

With a 40,000 kbps request and an application that accepts that rate,
enabling `app.limit` gives 35,000. Selecting `app.economy` gives 20,000.
The decorator now wraps the alternative. Restore `app.rate` to use the
original code again. The same settings UI can edit the operation's
`provider` choice and each decorator's `enabled` switch.

- Register once and share the `Operation`. Use `select(revision, id)` and
  `Manager::set_enabled` with the reviewed page revisions. Edits affect future
  opens. A removed selection needs a new choice.
- For expensive resources use `open` with a factory. Only the selected
  provider opens. `bind` adapts an already available function. The app keeps
  its buffers, clock, device policy and transport.
- Use `operation_for::<Request, Reply, Session>`, `decorate_for` and
  `replace_for` to give factories read-only session data, such as a pinned
  output. Pass that data to `bind_for` or `open_for`. Copy the parts needed
  after initialization into each stream's state.
- Existing SDK providers can use `open_capture` or `open_video` and their
  `_for` forms. Wrap a replacement with `operation::capture` or
  `operation::video`. The active stream implements `CaptureProvider` or
  `VideoProvider` and works with existing hooks and cleanup. The video
  request is `Option<Frame>` so a provider can take a non-copyable lease.
- The first registered decorator runs first on entry and last on return.
  `next.call` consumes the continuation. Forward the result unchanged to
  inherit its decision. A decorator answering directly must fulfill the
  request or explain the change. Use `delivered_when(Option::is_some)`
  for custom operations with idle replies. The typed adapters set it.
- Check `skipped()` for optional startup failures. Discard the item on error.
  A failed decorator retires for subsequent calls. A provider panic or
  invalid outcome closes the stack. The SDK never retries an operation or
  silently opens the application implementation after a replacement fails.
  Release with `close` or drop on the opening thread.

Linked plugins run inside the host and must be trusted. For calls between
processes, Linux hosts can expose an existing service to
[signed decorators and replacements](owner-interfaces.md).

## Connect one hook

For byte processors, open [`extensions`](../abi/extensions.md) with a peer.
Use `stage.register`, `stage.save` and `stage.open` to configure and
activate the stack. Process each item with `stage.process`, check
`stage.status` for the outcome and retire the stack with `stage.close`.

### Typed Rust stage

Open a private SQLite file in an existing application data directory. Use a
separate database per application profile. Register trusted linked plugins at
startup, then open one stack per stream on the thread that owns the buffers.

```rust,no_run
use std::path::Path;
use streaming_host_plugins::{
    Error, Manager, sdk::{outcome::Decision, settings::Field},
};

fn example(path: &Path, pixels: &mut [u8]) -> Result<(), Error> {
    let manager = Manager::open(path)?;
    let mut filters = manager.stage::<[u8]>();
    filters.register("example.gain", "Brightness",
        [Field::integer("gain", "Gain", 8, 1..=32)],
        |settings, _context| {
            let gain = settings.get::<u8>("gain")?;
            Ok(move |frame: &mut [u8], result: &mut Decision| {
                for byte in frame {
                    *byte = byte.saturating_add(gain);
                }
                result.fulfill(Ok(()))
            })
        })?;

    // On an operator's enable action, use the revision they reviewed.
    let page = manager.entry("example.gain")?;
    manager.set_enabled(&page.id, page.snapshot.revision, true)?;

    let mut hooks = filters.open();
    // Call on each writable frame before handing it to your encoder.
    hooks.process(pixels)?;
    Ok(())
}
```

`Stage<T>` accepts any application type, including slices. Its enabled switch
defaults to off. Opening reads settings once. Later edits take effect on the
next open. Processors run in registration order. Use `context.defer_cleanup`
for partial initialization and shutdown. Check `skipped()` for startup
failures. On a processing error discard the partially modified item or restore
a clean copy. The failed hook retires and the rest are available for the next
item. Rust panic containment requires unwinding. Only run trusted code in process.

## Manage settings and updates

| Task | [Manager methods](../abi/managers.md#host) | Rust implementation |
| --- | --- | --- |
| Register a linked plugin | `register_builtin` | `register_builtin(id, schema)` returns a read-only `Reader` scoped to that ID |
| Display controls | `catalog`, `entry` | `catalog()` or `entry(id)` returns the schema, revision, values and any invalid fields |
| Save selected fields | `save`, `set_enabled` | `save(id, revision, edits)` or `set_enabled(id, revision, enabled)` for a declared Boolean switch |
| Read runtime values | `snapshot` | `Reader::snapshot()` or the host's `snapshot(id)` refuses invalid stored overrides |
| Manage signed updates | Open with `inventory`, then call `updates.request`, `updates.tick` and `updates.status` | `updates(inventory)` for local repositories, `updates_with_https(inventory, get)` for host-managed HTTPS |
| Supply session or provider hooks | Open [`extensions`](../abi/extensions.md) with the shared `manager` | `extensions::Extensions` and the re-exported `sdk` provider contracts |

Use `Manager::new(database)` when the host already owns an SDK database.
Clones share the catalog. The host authenticates its settings UI, validates
application-specific edits, and supplies trusted paths, keys and grants. On
`Conflict` refresh the page and ask the operator to review newer values.
`invalid_fields` identifies values that must be corrected before activation.
The toggle edits a setting. The managed stage observes it automatically.
Other existing plugins decide how to use their settings.

Create one queue and clone it for the UI and service timer. The default
automatic policy is off. Call `tick()` about once per minute when scheduling
is wanted. Poll `status()` until `busy` clears and inspect per-package errors.
A manual `Check` discovers offers. `Download` verifies and caches an offer.
`Install` selects the verified release for a future launch. Running code
keeps its current version. The host chooses when to reopen or restart.

```rust,no_run
use std::path::Path;
use streaming_host_plugins::{Manager, Error, queue::{Action, Inventory, PackageUpdates}};

fn check(manager: &Manager, path: &Path) -> Result<PackageUpdates, Error> {
    let queue = manager.updates(Inventory::from_config(path)?)?;
    queue.request(Action::Check, None)?;
    Ok(queue)
}
```

An operator-owned `inventory.json` can name multiple bundles. It can also list
`sessions` paths on Windows and Linux, and `observers` paths on Linux.
Relative file names resolve beside their containing configuration.

```json
{"bundles":{"example-host":"bundle.json"}}
```

Each `bundle.json` pins an Ed25519 public key, base version, private writable
storage directory and an absolute repository path or HTTPS URL.

```json
{
  "pinned_key": "publisher.pem",
  "updates": {"version":"1.0.0","directory":"store","repository":"/srv/releases"}
}
```

Publish from a separate machine with Python 3 and OpenSSL 3. Keep the signing
key on that machine. Use the platform and architecture returned by
`updates::Package::target()`, for example `example-host/linux-x86_64`.

```sh
python3 host-plugins/tools/publish_plugin_update.py --bundle releases example-host linux-x86_64 2.0.0 host.bundle publisher.key
```

Omit `--bundle` for a worker. An application bundle is opaque to
the SDK. At startup use `Package::bundle_named(id, config)?.installed_bundle()?`
to recheck the selected file, then apply your own deployment policy. No
repository supplies local paths, privileges or network grants. An HTTPS
callback must enforce the host's TLS, timeout, size and network policies.

Distribution libraries linked by the host use the separate
[native module updater](../modules/README.md) for selection and rollback.
The package queue manages signed host bundles and signed workers.

### Review worker access

On a trusted [`packages`](../abi/packages.md) endpoint, use `session.review`
for the configured graph, then `permissions.list` and `permissions.decide`.
Keep the operator's identity, approval and deployment policy in the host.

On Linux and Windows, call `session_config::review` with the host database
and operator configuration to preview access without launching workers.
Show the operator the verified publisher, requested operations and scope.
Use `permissions::list` and `permissions::decide` for review and revocation.
Native Root providers also need a local approval and a startup pin.

Both manager queue constructors use that same database. When constructing
a queue directly, attach it with `with_permissions` before sharing the queue.
An update can retain approved access for the same publisher and deployment.
Additional required access keeps the update staged. New optional access stays
off until approved. A version change alone does not require another decision.

The [sandbox and security guide](../host/security/README.md) describes
named files, network peers and the worker API. Connect to a granted peer
through the broker to send data and read replies.
The [signed worker checks](../abi/tests/signed_channels/README.md) exercise
named peers, caller scope, revocation and protected-state decisions with
disposable test data.
The [storage checks](../abi/tests/signed_storage/README.md) cover separate
read and write grants, field approvals and private state after a restart.

## Add more hooks when needed

- **Session events and providers** — Register `add_session_hooks` or
  `add_stream_hooks` on `extensions::Extensions`. Call `begin` with negotiated
  stream information and a deadline. Retain the watch for that generation.
  Apply only the bindings that match your providers. Keep session policy,
  authentication and transport in the application.
- **Linux capture metadata** — `observers::CaptureObservers::load_with_settings`
  loads pinned, signed observers. Pass `Observation` values to `observe` from
  the existing capture loop. [The worker test](tests/signed_observer.rs)
  shows a real isolated observer, live updates and a fresh launch.
- **Linux and Windows session workers** — `session_config::load` takes the trusted
  configuration, a manager clone and a `services::NetworkHost`. Register the
  monitor before sharing the graph and use `Extensions::attach_graph` for
  session hooks. The host supplies its audit sink and authorizes each capability.

Settings, linked operations, stages, session hooks and signed bundle management work
on Linux, Windows, macOS and Android. Android apps supply private writable
paths. Sandboxed workers use Bubblewrap and namespaces on Linux and
AppContainer on Windows. Other platforms do not launch these workers in process.

## Desktop sessions

Use one [`desktop` endpoint](../abi/desktop.md) per stream. The
[desktop example](../examples/host-plugins/examples/desktop.rs) shares the
database across capture workers and verifies that the timeline survives a
source change. Run it from the SDK root.

```sh
cargo run --locked --manifest-path examples/host-plugins/Cargo.toml --example desktop
```

### Rust session implementation

Applications that already supply capture, encoding and transport can
keep using the operation builder alone. To use the SDK video workers,
import `streaming_host_plugins::services::desktop_session`. The
[implementation](services/src/desktop_session.rs) and
[executable tests](services/src/desktop_session/tests.rs) are independent of
the application and wire protocol.

1. Start one `DesktopSession` per stream. Open the selected capture layer
   on `session.input()`. A capture reopen can reuse this input, retaining
   the timeline without retaining the previous desktop image.
2. Use `DesktopSession::first_frame` to validate a source. On event-driven
   desktops a host can put `CadencedCapture` inside the owner factory.
   Give it the source clock and a safe retain function, such as
   `EncoderFrame::retain_cv_pixel_buffer`. Only a successful idle poll permits
   repetition. A replacement can supply a different cadence.
3. Start the encoder for that input and call `qualify` with a deadline and a
   cancellation callback. For host-specific frame types use `qualify_with`.
   Send the returned access units, including the initial keyframe, through
   your transport. Keep polling while the stream is active.
4. Stop capture before calling `drain` at shutdown. Draining a running
   encoder to obtain its first frame can end the stream prematurely.

## macOS host credentials

With `host-managers`, open [`state`](../abi/state.md#choose-the-connection-at-open)
using `{"channel":"keychain","id":"com.example.host"}` and use `secret.get`
and `secret.exchange`. Keep secret bytes out of logs. The
[desktop example](../examples/host-plugins/examples/desktop.rs) opts into
a live check with `--features macos-keychain` on an unlocked Mac.

For the Rust implementation, enable `macos-keychain` to keep your own host's credentials in the signed-in
user's local Keychain. Your application retains its identity format and
streaming code. Amaterasu selects the same backend with its own built-in
namespace through `protected-state`. Other applications can leave
that feature disabled.

```toml
[dependencies]
streaming-host-plugins = { path = "sdk/host-plugins", features = ["macos-keychain"] }
```

```rust,no_run
# #[cfg(all(target_os = "macos", feature = "macos-keychain"))]
fn provision(identity: &[u8]) -> Result<(), streaming_host_plugins::Error> {
    let credentials = streaming_host_plugins::keychain::open("com.example.host")?;
    credentials.compare_exchange_secret("identity/v1", None, Some(identity))?;
    Ok(())
}
```

Choose a stable application ID in trusted host configuration. Use up to 128
lowercase ASCII letters, digits, dots, hyphens or underscores, starting with a
letter. Distinct IDs keep the same literal key separate. The ID names a scope.
macOS enforces Keychain access for the host application. Share a handle only
with code authorized to read every credential in its scope.

Call `get_secret("identity/v1")` to reopen a record. Creating an existing record
returns `StateError::Conflict`. To rotate or delete it, supply the previous bytes
as the expected value and pass the new bytes or `None` as the replacement.
A denied request returns an error. Keep the same macOS account, default local
Keychain and application signing identity across launches.

To run the native check, open Terminal on the unlocked Mac and run this from
the SDK root. An SSH session may lack access to the desktop user's Keychain.
The test provisions two randomly scoped fixtures, reopens a store, checks
concurrent rotation and retires both records.

```sh
cargo test --locked --manifest-path host-plugins/Cargo.toml -p streaming-host-plugins \
  --features macos-keychain --lib keychain_provisions_reopens_scopes_and_retires \
  -- --ignored --test-threads=1
```

## C and C++ hosts

Link `streaming_abi` and add `abi/include` to the compiler's include path.
Open a manager with the [host configuration](#wrap-or-replace-a-call).
Register the host's schemas on each startup before reading the catalog.
The catalog reflects registrations on this manager, so opening a new
connection to the same file alone gives an empty catalog.

```c
#include "streaming_sdk.h"
#include "streaming_catalog.h"

#define LITERAL(name) {(const uint8_t *)(name), sizeof(name) - 1}

int32_t open_settings(streaming_bytes config, streaming_endpoint **host,
                      streaming_write write, void *context) {
    const streaming_bytes domain = LITERAL(STREAMING_DOMAIN_MANAGERS);
    return streaming_open_v1(domain, config, NULL, host, write, context);
}

int32_t read_settings(streaming_endpoint *host, streaming_write write, void *context) {
    const streaming_bytes method = LITERAL(STREAMING_METHOD_MANAGERS_CATALOG);
    const streaming_bytes empty = {NULL, 0};
    return streaming_call_v1(host, method, empty, write, context);
}
```

Supply a synchronous writer for both calls. Copy the reply before the
writer returns and check the status before using it. On failure the writer
can receive a diagnostic. Call `streaming_close_v1` on the opening thread
after the final use. To receive plugin callbacks, supply a
[`streaming_peer`](../abi/include/streaming.h) at open.
The [C++ binding](../abi/bindings/cpp/README.md) also manages endpoint
lifetimes.

### Existing host-only C library

Build `cargo build --manifest-path host-plugins/Cargo.toml -p streaming-host-plugins-c --locked`
from the SDK root. Link `streaming_host_plugins_c` and include
`streaming_host_plugins.h`. Register linked schemas, read snapshots before
entering the frame loop and invoke your own plugin code. Release owned JSON
with `streaming_host_plugins_free`. The C queue supports local repositories.
For a live operation, register an array of `StreamingHostPluginV1` records
using `streaming_host_plugins_operation_register`. Supply before and/or
after callbacks for a decorator or a replace callback for an alternative.
Open with the existing function, its private context and an optional
read-only session value shared during setup. The SDK handles forwarding
and close order. The [C and C++ example](capi/tests/owner_operation.c)
uses an unchanged encoder and checks idle replies, errors, switching and
shutdown. Keep callbacks loaded and on the opening thread through close.

See the [C host](capi/tests/standalone_host.c) and [signed update
test](capi/tests/signed_updates.py).
