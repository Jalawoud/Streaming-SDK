# Cooperating plugins in Tsuki and Amaterasu

Use a group for optional, versioned **control messages**. On Linux and Windows the same operator command runs in the two application runtimes. The application selects and pins each installation and opens each approved resource. The default is one restricted process per installation. A process has a private broker connection, a bounded queue and its own supervisor. No worker gets the operator channel.

Use the [media and launcher APIs](../client/README.md) or [host SDK](../host/README.md) for streaming callbacks, device operations and user approvals. Adding a peer export does not load a media provider, join a live stream or grant access to an existing session. A CLI group ends when its input closes. An embedding application can retain a `Group` for the duration of its own session.

## Try two libraries

Start in the SDK source directory. Use the matching application and worker build. For a Linux modular distribution add `--peer-worker` when [building the package](../modules/README.md). A development build also works.

```sh
cargo build --locked --release --manifest-path groups/adapter/Cargo.toml
python3 scripts/test-plugin-groups.py --prepare ./demo \
  --adapter groups/adapter/target/release/streaming-peer-worker
tsuki plugins peers-v1 inspect "$PWD/demo/review.json"
```

Use `vibeshine-core` in place of `tsuki` for Amaterasu. On Windows use a full Windows path, `streaming-peer-worker.exe` and [a matching C compiler](adapter/README.md). Pass `--cc cl.exe` for MSVC. If Cargo uses a shared target directory, adjust the worker path accordingly. The example generator requires a new directory and never starts or approves a plugin.

For a Windows distribution, pass `--peer-worker PATH_TO_EXE` to Amaterasu's `packaging/windows/package.py`, or set `STREAMING_PEER_WORKER` to the absolute SDK worker executable before running Tsuki's Windows packaging script. Both package it as `libexec/streaming-peer-worker.exe`. Amaterasu also accepts `--module-state PATH_TO_EXE` for its separate trusted approval tool. Installing the worker does not grant a plugin access.

Both Windows installers accept the x64 worker only at this location. The module-state executable is host-only. To test both stage collectors with the same helpers, use [the Windows package test](../scripts/test-windows-package-helpers.py) with Python 3.11 or later. Pass the release C# compiler as `--compiler`, application roots as `--amaterasu` and `--tsuki`, and the two release binaries as `--peer` and `--state`. It stops before MSI authoring.

Review the account, group, processes, images, manifest digests, versions, entries, grants, file selectors, data permissions, topics and adapter. The receipt identifies that proposal. **It is a digest, not a credential or proof of consent.** Only the trusted user interface or operator may supply a previously approved digest. Protect the review, approval record, command input and results from plugins. Do not automatically pipe an inspection into a launch. Once satisfied, replace `APPROVED_RECEIPT` below with the displayed digest.

```sh
tsuki plugins peers-v1 run "$PWD/demo/review.json" APPROVED_RECEIPT
```

After `{"ready":true}`, send one JSON object per line. Each call returns a decision with a value or failure when the provider responds. Transport and policy errors can occur before any provider decision.

```jsonl
{"op":"call","interface":"example.panel","major":1,"method":"show","input":21,"timeout_ms":2000}
{"op":"call","interface":"example.meter","major":1,"min_minor":1,"method":"sample","input":19,"timeout_ms":2000}
{"op":"call","interface":"example.panel","major":1,"method":"status","input":null,"timeout_ms":2000}
{"op":"revoke","id":"meter"}
{"op":"call","interface":"example.panel","major":1,"method":"show","input":21,"timeout_ms":2000}
{"op":"close"}
```

Expect 42 from the optional method, 19 from the meter, 19 from the retained topic and 21 from the surviving panel after revocation. Either example also works on its own. The [cross-application regression test](../scripts/test-plugin-groups.py) compiles the pair once and runs each binary alone, with grants withheld, with peers in separate processes and in one explicitly shared process. Run it only on the supplied test sources.

```sh
python3 scripts/test-plugin-groups.py --adapter /absolute/path/to/streaming-peer-worker \
  --app tsuki=/absolute/path/to/tsuki --app amaterasu=/absolute/path/to/vibeshine-core
```

## Migrate a plugin

1. Export the [C peer table](adapter/include/streaming_peer.h) from a library, or use a scoped `streaming.interfaces.v4` worker. Keep the same versioned methods and JSON semantics in any trusted implementation. The group runtime always uses isolation. A pre-existing trusted callback or shared data structure needs an explicit adapter.
2. Publish a [source and release version](../plugins.md) and a descriptor for one interface major and minor. Use `optionalDependencies` for peers you can do without. The dependency version matches a release. Discovery also checks the interface version and permitted methods. Plan for unavailable or incompatible peers.
3. In the package manifest request required and optional operations. The **operator** selects a subset, lists callable application `entries` and records the positive installation revision, absolute paths and lowercase SHA-256 pins. See the generated `meter.json`, `panel.json` and `review.json`. A required operation without approval fails activation.
4. Approve calls per interface, major and method. For a topic such as `example.status`, grant `streaming.events` v1 `publish.example.status` and `read.example.status` separately. Choose `boolean`, `integer`, `string` or `json` and a retention depth of 1–64. A read without a cursor returns the latest visible event. A cursor returns the next retained event. Resynchronize after gaps. Reset cursors on restart.
5. Keep system handles, files, durable settings, sensitive actions and validation with the owner. Messages never substitute for a device, network, session or file grant. Keep all worker calls off audio, input, render and pacing threads.

### Keep a typed call across an asynchronous boundary

The [C panel](adapter/examples/panel.c) builds a local `MeterV1` function table inside each callback. Only a percentage and the resulting pixel count cross the connection. With an absent, incompatible or unapproved meter the panel displays the percentage. If an approved scale operation fails, the panel displays the percentage and reports a fallback. Keep both the function pointer and the host context local to that invocation.

In the trusted application, choose the version and reply type once and queue the operation on a control thread. For example, given a reviewed, live `group` and a selected `show` entry, the following submits one request.

```rust
use std::time::Duration;
use streaming_plugin_groups::{Group, InterfaceError, Method};

fn display(group: &Group) -> Result<(u8, bool), InterfaceError> {
    const SHOW: Method<u8, u8> = Method::new("example.panel", 1, 0, "show");
    let pending = group.submit_method(SHOW, &21, Duration::from_secs(2))?;
    // Perform other control work here before joining the same request.
    let report = pending.wait()?;
    let changed = report.decision.explanation().is_some();
    Ok((report.result?, changed))
}
```

For an event loop, retain a mutable handle and use `try_take()` on later ticks. It returns a report at most once. A provider failure has a decision and a failed `result`. A route rejection, expiry or wrong output type fails the outer call. Cancel or drop an outstanding handle to stop delivery and future effects. [Worker tests](tests/workers.rs) check that cancelled queued publications leave the subscriber's previous value intact and a later publication still arrives.

### Connect a live control provider

A trusted application can attach one independently activated provider to one dedicated, grant-free peer. Review an additional group field like this one. Replace the example digest with the verified source image hash.

```json
{"message_ports":[{"id":"example.control","contract":"session-hooks/1","release":"1.0.0","image_sha256":"7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a7a","interface":"example.meter","major":1,"min_minor":1,"method":"double"}]}
```

The application must approve the source independently. Construct `MessageIdentity` from the verified installation and its live, nonzero activation. Bind the returned `Group::message_port` to that source's private channel for this session only. A payload cannot select the caller. The endpoint accepts at most 8 KiB of JSON in either direction. Submit from a control thread, bound the deadline and handle an unavailable peer locally. The group blocks all other callers to this worker, including direct application calls. Do not use a privileged provider as the message source. A participant could pass on its own information.

Revoke the port when the source is withdrawn. Dropping it also retires the peer. A new activation requires a new group. See the [independent Tsuki example and tests](../runtime/tests/test-media-peer.py) and [worker checks](tests/workers.rs).

### File boundaries and data flow

To read a file, request and approve `{"interface":"streaming.worker","major":1,"operation":"file.read.input"}` and supply `"files":[{"name":"input","path":"/absolute/path","access":"read"}]` only in that installation's review. The broker resolves the file and binds the alias, path and OS file identity. Every forwarding participant needs the same scope. Groups permit no writes. A separate `streaming.worker` v1 `state` grant provides private, per-activation data only on a direct application call. The store caps keys at 128 and aggregate bytes at 1 MiB.

A reader, or anyone cleared to receive file-derived data, cannot send arbitrary messages to a peer unless its `data.send_file_data` and the recipient's `data.receive_file_data` are both true. This also applies in reverse to replies. All other publishers and readers on a sensitive topic must be cleared for that data. Otherwise even queue eviction and sequence changes could reveal a publication. Use different topics for different audiences. Even a single bit can leak information. For confidential readers leave both off. Use a broker-produced topic such as `{"name":"reader.active","schema":"boolean","capacity":1,"active":"reader"}` with a read grant. The broker alone emits true while the reader is active. No worker bytes enter it. A separate peer may publish an approved inbound status. The trusted application still sees its own direct responses and must protect them. Timing, withdrawal and process failure can reveal information. Do not use a shared process for mutually distrustful code.

### Lifetime and failure handling

* The authority comes from the private launch connection, verified images, application, account, revision, session and activation. A new launch gets a fresh session and activations. The receipt binds the review path, contents and selected file identities. Replace a group on update or permission change. The broker verifies installed bytes again before launch. It checks file identities, sizes and modification metadata on refresh. An observed change to a manifest, image, adapter or review retires the group. The installer must revoke before replacing packages, including any metadata-preserving change. Use `Group::revoke` to stop a member immediately, including queued work. Completed effects cannot be undone.
* Deliberately sharing a process requires `"share_memory_data_and_failure":[["meter","panel"]]` **and** identical grants, file scopes, imported peer authority and data permissions. The example's default unequal grants are rejected for sharing. Each shared unit accepts 2–8 libraries. Private state or `data.private_memory` requires separate processes. Treat the whole unit as one principal. All members can access its memory and affect its availability. Revoking any member retires the unit.
* The Rust broker supports 32 installations and 32 topics per group, 16 queued requests per worker, 512 charged operations per second per endpoint, 64 KiB method payloads, 8 KiB events and a maximum five-second call deadline including queue time and nested dispatch. `Group::submit` returns a `Pending` handle. Poll with `try_take`, cancel or drop to discard late effects and results. `call` and `wait` block. The operator CLI processes lines sequentially. Use the Rust API for concurrent revocation and cancellation. A stuck or broken worker is retired. Reinspect and explicitly launch a new group for recovery. Do not retry a potentially completed effect blindly.
* A scoped executable can retain a one-shot peer call from an authorized direct entry. For example, add `"deferred":[{"from":"schedule","effect":{"interface":"example.meter","major":1,"operation":"double"}}]` on the scheduling installation. Approve its own entry and the peer method. The broker stores the original arguments and chain for at most five seconds, with 16 retained jobs per process. Dispatch requires successful entry completion, an idle channel and unchanged live authority along the chain. It cannot replace the target, reassign the receipt or acquire a new privilege.

## One approved application call

An application that needs one bounded reply can call
[`Proposal::call_isolated`](src/isolated_call.rs) with a previously approved
receipt, typed `Method`, selected input and deadline. The proposal must have
one executable worker and exactly that application entry. Library adapters,
shared processes, other grants, topics, file scopes, deferred work, media
ports and file data routes are refused. The broker rechecks the review
before returning a result. The worker sees its input and can influence
its answer, timing or failure. Only send data the operator approved.
Run this blocking operation on a control thread or companion.

The [display contributor](examples/library_view.rs) implements
`streaming.library` version 1.0, operation `project`. Its independent worker
shortens titles beginning with `Co-op: ` and suggests hiding utilities.
The [preparation script](examples/prepare_library_view.py) writes an
unsigned local example into a new directory. The example's source field
is an illustrative identifier. Inspect the code and verify the actual
worker and manifest digests before use.

```sh
cargo build --locked --release --manifest-path groups/Cargo.toml --example library_view
python3 groups/examples/prepare_library_view.py groups/target/release/examples/library_view ./view
tsuki plugins peers-v1 inspect "$PWD/view/review.json"
```

On Windows use the matching `.exe` and absolute Windows path. For another
Cargo target directory substitute the path to its `examples/library_view`.
The review alone launches nothing. Once the operator approves this worker
and the selected titles, the [Qt client](../client/qt/README.md#optional-library-view)
can request a view. A client companion can also accept a small test on
standard input. Replace `APPROVED_RECEIPT` only after independent review.

```sh
printf '%s\n' '[{"title":"Co-op: Maze","running":false}]' | \
  tsuki plugins peers-v1 library "$PWD/view/review.json" APPROVED_RECEIPT
```

To combine independently approved projections, append
`and SECOND_REVIEW SECOND_RECEIPT` to the library command for each
additional worker, up to eight in total. Each sees the original titles
and its own temporary slots. The first changed title and first nonzero
order win independently in argument order. A negative visibility vote
hides a non-running entry. A stale approval or invalid reply discards
the entire result.

The expected application reply is `[{"alias":"Maze","order":-10,"visible":true}]`.
The companion retains running state and sends only
`[{"slot":1,"title":"Co-op: Maze"}]` to the worker. The worker replies with
one record for each slot, e.g. `[{"slot":1,"title":"Maze","order":-10,"visible":true}]`.
Slots start at one and expire after this request. Use 1–64 entries,
nonblank titles up to 512 UTF-8 bytes without control or directional
formatting characters, signed 16-bit order and boolean visibility.
Each message is limited to 64 KiB. The client applies these values with
per-request library enrichment and filtering hooks. It keeps running
games visible and rejects partial, duplicate or out-of-range replies.

## Bound a stream before connecting

The [stream limits worker](examples/stream_limits.rs) uses a single
`streaming.limits` 1.0 method named `propose`. It receives only
`"transport"`, `"pacing"` or `"both"`. Choose these independently. A transport
reply supplies a `kbps` range and a pacing reply supplies a `horizon_us` range.
Each requested range needs an integer `min` and `max`, and may include an
in-range integer `preferred`. The client rejects extra fields, mismatched
axes and out-of-range values. It accepts 500–3,000,000 kbps and 0–25,000 µs.
The PC, game, chosen bitrate and queue measurements stay in the application.

Build and inspect the example on Linux or Windows. Use the executable's
`.exe` suffix on Windows. In this example the operator chooses an ordinary
30 Mbps offer, a 500 kbps step and a 3 ms queue horizon for the preview.

```sh
cargo build --locked --release --manifest-path groups/Cargo.toml --example stream_limits
python3 groups/examples/prepare_library_view.py --limits groups/target/release/examples/stream_limits ./limits
review="$PWD/limits/review.json"
tsuki plugins peers-v1 inspect "$review"
tsuki plugins peers-v1 limits "$review" APPROVED_RECEIPT transport preview 30000 500 3000
```

Check the image, scope and receipt before previewing. Inspect the proposed
range before supplying the exact confirmation. For the included example
the confirmation below means a 500–40,000 kbps range, a 23,750 kbps
preference and no pacing contribution. Substitute your own verified PC
and selected game only when you intend to start playback.

```sh
tsuki plugins peers-v1 limits "$review" APPROVED_RECEIPT transport stream \
  'Transport,kbps=500..40000@23750,horizon_us=-' ADDRESS APP-ID --bitrate=30000
```

For independent contributors, append `and FILE APPROVED_RECEIPT AXES`
before `preview` or `stream` for each additional review, up to eight
workers total. The following command combines two separate deployments.

```sh
tsuki plugins peers-v1 limits "$review" RATE_RECEIPT transport and "$other" QUEUE_RECEIPT pacing preview 30000 500 3000
```

Each worker sees only its own axes and gets its own isolated invocation.
Multiple proposals appear in an array in operator order. Use the entire
quoted confirmation returned by the preview, including the `+` separators.
A failed review or changed proposal cancels the entire attempt. For
overlapping axes the first compatible constraints take precedence.

The launcher checks the deployment again for every attempt. A new value
or a changed receipt stops the attempt before host selection. The worker
gets no other grants and closes before connection. Its accepted ranges
last for this attempt only. The client intersects compatible ranges after
linked application policy and keeps the protocol floor, step and user
ceiling. A conflicting range cannot displace an earlier bound. The ordinary
500 kbps step produces 23,500 kbps in the example. PyroWave uses a 5,000
kbps step. The queue horizon affects only eligible low-latency, contiguous
pictures, with at least one frame period protected. It is not measured
latency. The [test](../runtime/tests/test-stream-limits.py) accepts
`--queue PLAYER EXAMPLE` to check an actual picture-selection difference
as well as refusal, replacement and the same image's direct result.

## Verify

Run the [isolated worker tests](tests/) and [adapter tests](adapter/tests/) on Linux with Bubblewrap available. On native Windows, run [the PowerShell qualification script](../scripts/test-sandbox-groups.ps1). The [supervisor guide](../host/sandbox/README.md) describes OS-specific requirements.

```sh
cargo test --locked --manifest-path groups/Cargo.toml
cargo test --locked --manifest-path groups/adapter/Cargo.toml
```
