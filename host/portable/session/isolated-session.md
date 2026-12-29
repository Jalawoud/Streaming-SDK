# Run a portable session library in a signed worker

On Linux and Windows x64 the session graph can run an existing
`streaming_plugin_v1` library unchanged. Choose `"execution":"portable"`.
Each package has one signed adapter and **one library in one process**. The
host never loads the library. This route supports preparation, lifecycle events
and custom versioned byte methods. [Media observation](isolated-media.md)
has its own grants and worker. Status and controller preferences need no
permission to receive pixels or sound.

## Build the examples

Run these commands from the SDK root. Set `broker` to the absolute path of
the matching `streaming-host-module-state` or `vibeshine-module-state`
program. Use a fresh directory for `out`. The example policy targets app
ID 1. Set the approved application IDs in the two policy files before signing.

```sh
cargo build --locked --manifest-path host/Cargo.toml -p streaming-portable-session \
  --features session-worker --bin streaming-session-worker
adapter="$PWD/host/target/debug/streaming-session-worker"
examples="$PWD/host/portable/session/examples"
out="$(mktemp -d)"
cc -std=c11 -fPIC -shared -Ihost/portable/include host/portable/tests/session_plugin.c -o "$out/primary.so"
cc -std=c11 -fPIC -shared -Ihost/portable/include "$examples/portable_peer.c" -o "$out/peer.so"
cp "$examples/graph.json" "$out/"
```

Use the actual Cargo target directory if overridden. For UCRT64 Windows
use an x64 Windows adapter and compile both DLLs with `gcc -std=c11
-shared -static-libgcc` and the same public include path. Use `.exe` and
`.dll` in the paths. Build with only dependencies available in the sandbox.
The launcher does not mount sibling dependencies or working files.

The publisher bundles the descriptor, adapter and library into one signed
artifact. In this shell example `keys` names a private directory with separate
Ed25519 signing keys `primary.key` and `peer.key`. Keep those keys away from
the host. Deliver the public keys through a trusted channel. The test
identifiers come from [the graph](examples/graph.json).

```sh
for role in primary peer; do
  id=example.session
  if [ "$role" = peer ]; then id=example.preferences; fi
  python3 host/portable/tools/package_session.py "$examples/$role.policy.json" \
    "$adapter" "$out/$role.so" "$out/$role.bundle"
  "$broker" package-worker "$out/$role.bundle" "$examples/$role.manifest.json" "$out/$role.worker"
  "$broker" signing-input "$id" "$out/$role.worker" > "$out/$role.input"
  openssl pkey -in "$keys/$role.key" -pubout -out "$out/$role.pem"
  openssl pkeyutl -sign -rawin -inkey "$keys/$role.key" -in "$out/$role.input" -out "$out/$role.sig"
done
```

Use only the worker, detached signature and independently checked public
key for each package. Install them with the graph in an operator-controlled
directory. A Linux host running as root must specify the ordinary worker
account in that graph. Windows uses the current user.

## Review and select

1. Run `"$broker" review-interfaces DATABASE /absolute/path/graph.json`.
   Inspect each publisher, artifact, isolation mode, application IDs, methods
   and optional imports. Each must have its own User review. Approve just the
   wanted operations under **Plugins → Permissions** or through
   `decide-permissions` against the same database. Withhold the peer's optional
   `example.session/1 phase` to see its independent behavior.
2. Set `VIBESHINE_SESSION_HOOKS` to the absolute graph path and start the
   Amaterasu host with that database. If a graph already exists, merge the
   providers and hook participants and review the complete graph again.
   Changes to the graph, package or policy require a new matching review.
3. To run either package alone, remove the other registration and its
   participants from both hook lists. Keep the remaining manifest and library.
   An absent optional import has no route. A required missing grant prevents
   activation. Never retry a failed isolation attempt by loading a DLL locally.

The [primary](../tests/session_plugin.c) requests a stick deadzone
of 4096, inverts right Y, halves rumble and reports its last phase. The
[peer](examples/portable_peer.c) independently requests 80% haptics. A valid
phase reply lets it request the software encoder. The host decides whether
the encoder is eligible. The peer publishes `example.preferences/2 status`
with two bytes giving its own and the observed phase. A missing peer produces
255 in the second byte. The [Rust listener](../../examples/portable_status.rs)
shows a separately reviewed worker calling that method and recording its
own connection count in private state. It needs `state` and the exact
`status` import to save both results.

## Authority, lifetime and limits

- Use v2 User manifests and independent reuse. The descriptor's `prepare`
  and `event` entries require `portable.prepare` and `portable.event` under
  `streaming.worker/1`. These callbacks come only from authenticated host
  broadcasts with positive session and PLAY identifiers. Include an explicit
  sorted list of up to 32 approved application IDs. This scope covers **every
  client and seat for those apps**. Use a scoped plan worker if that is too broad.
- Any other export requires `portable.invoke` on the provider plus an approved
  interface, major and operation on the caller. During prepare and event a
  library may import custom methods from another isolated portable package.
  The caller's grant must be in both its signed request and the graph. No
  forwarding to a built-in, privileged operation, settings, another layer
  or generic worker capability is allowed. The receiver must validate bytes.
- The portable v1 request names a major version. A provider advertises a
  minor version in the descriptor. Require a new major or a distinct method
  for incompatible payloads. Each direction supports up to 16,383 binary
  bytes, serialized as a JSON byte array for the worker transport. The host
  limits each descriptor to 16 methods and the signed policy to 8 KiB.
  Callback deadlines are shared across nested calls. Avoid blocking I/O.
- Application filters protect delivery of callbacks. Custom exports are
  explicitly authorized **data sharing**. A library can deliberately report
  retained state from a previous generation. Omit those methods or grants if
  session-derived information must remain private. A status reply confers
  no session or resource authority. Use one app per deployment where needed.
- Revocation withdraws the affected worker and its leased preferences.
  Independent contributions continue. Notifications and preparation can be
  skipped after failure or timeout. A previously received value cannot be
  recalled from a peer. An encoder already chosen can run to the end of that PLAY.
- The adapter does not expose managed runtime loading, host symbol lookup,
  shared memory, files, settings, private state, network or hardware access.
  Move those needs to a separately reviewed, narrowly scoped worker. Other
  platforms retain their individual trusted adapters only for these callbacks.

## Check a reviewed local build

The following regression loads the **reviewed test library** in-process
for comparison as well as through the actual supervisor. Never point it at
unreviewed artifacts. Run before removing the two test libraries from `out`.

```sh
VIBESHINE_TEST_PORTABLE_ADAPTER="$adapter" \
VIBESHINE_TEST_SESSION_C="$out/primary.so" \
VIBESHINE_TEST_SESSION_PEER="$out/peer.so" \
cargo test --locked --manifest-path host-runtime/Cargo.toml -p streaming-host-core \
  --lib signed_portable_session_libraries -- --ignored --test-threads=1 --nocapture
```

For the Amaterasu Windows Desktop qualification, stage the local adapter
and reviewed examples as `streaming-session-worker.exe`, `session_plugin.dll`
and `portable_peer.dll`. Opt into `-CompareTrustedSessions`. The direct load is
only a test oracle. Normal service startup never enables it.

### Controller flags, application notifications and Rust services

Use the separate [C profile](../tests/profile_flags.c) and
[Rust peer](../examples/profile_peer.rs) to compare the same reviewed
libraries directly and under the supervisor. The dedicated graph requests
`example.session/1 signals`, which returns the current stream flags and
ordered lifecycle history. The Rust peer exports `example.preferences/2 profile`
with its last phase and the flags observed through that import. These are
separate operations from the earlier `phase` and `status` methods.

With `adapter` and `out` from above, and `portable_target` pointing at the
portable crate's Cargo target directory (normally `$PWD/host/portable/target`)
run the following commands on Linux.

```sh
cc -std=c11 -fPIC -shared -Ihost/portable/include host/portable/tests/profile_flags.c -o "$out/profile_flags.so"
cargo build --locked --manifest-path host/portable/Cargo.toml --example profile_peer
VIBESHINE_TEST_PORTABLE_ADAPTER="$adapter" \
VIBESHINE_TEST_PROFILE_C="$out/profile_flags.so" \
VIBESHINE_TEST_PROFILE_RUST="$portable_target/debug/examples/libprofile_peer.so" \
cargo test --locked --manifest-path host-runtime/Cargo.toml -p streaming-host-core \
  --lib signed_portable_profiles -- --ignored --test-threads=1 --nocapture
```

On Windows x64, use the same commands for Cargo with a GNU toolchain and
a common `CARGO_TARGET_DIR`. Set `$debug` to its debug output directory
including the target triple when applicable. In PowerShell, use the UCRT64
compiler and the previously built session worker.

```powershell
$env:VIBESHINE_TEST_PORTABLE_ADAPTER = Join-Path $debug 'streaming-session-worker.exe'
$env:VIBESHINE_TEST_PROFILE_C = Join-Path $debug 'profile_flags.dll'
$env:VIBESHINE_TEST_PROFILE_RUST = Join-Path $debug 'examples\profile_peer.dll'
gcc -std=c11 -shared -static-libgcc -Ihost/portable/include host/portable/tests/profile_flags.c -o $env:VIBESHINE_TEST_PROFILE_C
cargo build --locked --manifest-path host/portable/Cargo.toml --example profile_peer
cargo test --locked --manifest-path host-runtime/Cargo.toml -p streaming-host-core --lib signed_portable_profiles -- --ignored --test-threads=1 --nocapture
```

The three tests use generated controller state and a synthetic application
provider. Expect an inverted left stick, reduced rumble after resume, an
ordered status history through launch failure and both exit outcomes, and
a deadzone only after approving the exact peer import. The Rust profile
receives a host service table even without that grant. `Services::available`
reports the table's presence. The operation itself can still be denied.
The peer's own embedded controller logic uses `Host::prepare` and
`Host::event` without the table. It belongs to the same Rust binary and
retains right-stick inversion either way. No physical devices are accessed.
