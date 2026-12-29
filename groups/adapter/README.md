# Native peers for isolated groups

Use this adapter for small control requests and optional status events on Linux and Windows. The application owns installation, approval, file selection, session lifetime and the private service connection. It starts a restricted worker per library by default. The adapter has no trusted-mode fallback.

## Choose a migration path

| Current package | What to do |
| --- | --- |
| Native library exporting [`streaming_peer_query_v1`](include/streaming_peer.h) | Use the same binary for its target OS and architecture alone, with optional peers, or in an approved shared unit. Install the matching adapter and pin both images. |
| Executable already speaking scoped `streaming.interfaces.v4` | Use `kind: worker` with its matching descriptor and package manifest. It runs in its own process. It must use the broker for resources and carry the active call ID. |
| Legacy executable that speaks only `streaming.interfaces.v3` | Rebuild with the scoped SDK worker helpers for groups. An older handshake cannot authenticate a forwarded call. |
| Portable `streaming_plugin_v1`, client, media or host provider | Keep using the appropriate role loader. A portable observer can use [separately authorized media copies](../../host/portable/session/isolated-media.md). A group participant needs an additional peer export or a scoped executable. Peer grants supply no media frames, hardware handles or application settings APIs. |
| Symbol lookup into another plugin, shared files or shared memory | Define a versioned JSON method or typed topic. Pass values through the broker. Keep pointers and handles inside the owning process. Use host-approved aliases for reads and the application's separate persistent settings API for durable preferences. |

## Build from the SDK root

Use stable Rust with edition 2024 support. Run Linux tests where Bubblewrap and unprivileged user namespaces are available.

```sh
cargo build --release --locked --manifest-path groups/adapter/Cargo.toml
mkdir -p peer-examples
for name in meter panel; do
    cc -std=c11 -fPIC -shared -fvisibility=hidden -Igroups/adapter/include \
        "groups/adapter/examples/$name.c" -o "peer-examples/$name.so"
done
cargo test --release --locked --manifest-path groups/adapter/Cargo.toml
```

On native Windows x64, use an MSVC developer PowerShell or a Windows GNU shell with `gcc.exe` on PATH. Match the Rust host toolchain. The [qualification script](../../scripts/test-sandbox-groups.ps1) runs the AppContainer checks as an ordinary desktop user.

```powershell
cargo build --release --locked --manifest-path groups/adapter/Cargo.toml
New-Item -Type Directory -Force peer-examples | Out-Null
foreach ($name in 'meter','panel') {
    $src = "groups/adapter/examples/$name.c"
    $dll = "peer-examples/$name.dll"
    if ((rustc -vV) -contains 'host: x86_64-pc-windows-gnu') {
        gcc.exe -std=c11 -shared -static-libgcc -Igroups/adapter/include $src -o $dll
    } else {
        cl.exe /nologo /std:c11 /LD /MT /D_CRT_SECURE_NO_WARNINGS /Igroups/adapter/include $src "/Fe:$dll" "/Fo:peer-examples/$name.obj"
    }
    if ($LASTEXITCODE) { throw "Failed to build $name" }
}
./scripts/test-sandbox-groups.ps1
```

Install a regular copy of `streaming-peer-worker` (Windows `.exe`) from Cargo's release directory. Cargo artifacts can be hard-linked. Install regular library files with only runtime dependencies available in the restricted image. Windows limits dependency search to System32.

## Wire the examples

The [integration fixture](tests/isolated.rs) constructs two manifests, a pinned deployment and independent grants. For real installations, use the application's review flow. Compare the proposed process list, package identities, hashes, versions, selected entry methods, grants and resource scopes before approving the receipt. Never echo an unreviewed proposal into a launch.

* [Meter](examples/meter.c) 1.1 accepts `sample(21)` and returns 21 on its own. With `streaming.events` v1 `publish.example.status` it can also publish that integer.
* [Panel](examples/panel.c) 1.0 accepts `show(21)` and returns 21 on its own. Declare the optional meter dependency and grant the panel `example.meter` v1 `double`. With a compatible provider at minor 1 or later it returns 42.
* Declare the integer topic `example.status` and grant `read.example.status` to the panel. `status(null)` returns the latest value. `next(null)` consumes retained values using a per-instance cursor. Missing status returns `null`.
* Grant `streaming.worker` v1 `file.read.input` and bind `input` to a reviewed file for `read(null)`. The examples return up to 256 bytes as hex or `null` on failure. Forwarding a read preserves the caller's resource restrictions. Private `state` is scoped to one activation and clears at restart.

File access and permission to exchange file-derived data are separate decisions. Keep arbitrary outgoing channels blocked for confidential readers. Enabling `send_file_data` and `receive_file_data` permits deliberate disclosure over approved channels. Even an integer status can encode private data. Use a broker-computed activation topic when that disclosure is unacceptable.

To share one process, the operator must list 2–8 libraries in `share_memory_data_and_failure` with identical effective authority, selectors, imports and data permissions. Every member can access the unit's memory and cause it to fail. Private memory or storage requires separate workers. Revoking one member retires the entire unit. Reinspect before relaunch.

## Embed an already trusted peer

An application that has separately approved native code for **full host access** can reuse its v1 callback table. This is an opt-in Rust library. The group launcher never selects it, including after a worker failure. The application must already own the trusted factory, its dependencies and a residency guard. There is no library path parameter.

```toml
streaming-peer-worker = { path = "sdk/groups/adapter", default-features = false, features = ["trusted-embedding"] }
```

Register one principal per `SessionInterfaces::register_builtin` factory on its own provider thread. Pass the same selected outbound operations into the registry and the router. For instance, with a verified `expected` panel descriptor and the already authenticated v1 `factory` and `image` guard, register only the selected public entries.

```rust
let outbound = approved.clone();
session.register_builtin("panel", "example.panel", 1, &approved, move |ctx, services| {
    // SAFETY: the host authenticated this exact v1 image for direct
    // execution and pins its code and static storage through final close.
    let table = unsafe { streaming_peer_worker::TrustedTable::query(factory, image)? };
    Ok(streaming_peer_worker::trusted_router(
        table, &expected, &["show", "status", "next"], &outbound, services, ctx,
    )?)
})?;
```

The [embedding test](tests/support/embedding.rs) shows the complete meter, panel and topic setup. Discovery, reported calls, snapshots and cursors use the supplied SDK services. Keep those services bound to this registration, enforce the caller chain, and retire the registry on a principal, scope or approval change. Events from a built-in publisher live with this session. A new registry starts with an empty history. Cancellation stops SDK dispatch. The table cannot request worker state or file channels. Native code still has the host's direct memory and OS access, so use separate restricted workers whenever independent enforcement is required.

Run the identical-binary comparison with regular desktop permissions on Linux or Windows.

```sh
cargo test --locked --manifest-path groups/adapter/Cargo.toml --features trusted-embedding --test isolated -- embedding:: --test-threads=1 --nocapture
```

## Implement the callback

Export the C factory with natural layout. Return a static descriptor, a synchronous `invoke` callback and optionally paired `open` and `close`. Use the host table only on the active callback thread. Set a valid outcome for every call and preserve provider explanations when forwarding results. A missing reply or timeout can follow a completed effect. Avoid automatic retries.

Keep work off media, input and pacing threads. The adapter allows 64 service callbacks per incoming invocation, including nested local calls. Requests and replies fit in 64 KiB each, events in 8 KiB. A full group queue or recursive entry may return busy. Reset discovery and event cursors at every new activation.

Run the [timing fixture](tests/support/profile.rs) alone to compare identical binaries and verified integer results. Its trusted baseline explicitly loads only test-authored libraries. Measurements exclude startup, worker CPU and media processing.

```sh
cargo test --release --locked --manifest-path groups/adapter/Cargo.toml --test isolated profile::control_calls -- --exact --nocapture --test-threads=1
```
