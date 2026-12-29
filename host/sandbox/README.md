# Process isolation for cooperating plugins

Use the [group loader](../../groups) for deployments. It binds verified bytes,
approval, selectors, account and session before opening a worker connection.
`Sandbox::broker_only()` selects the common OS policy for an identified,
live `User` activation. It never accepts a native or anonymous approval.
Each call to `spawn_piped` creates a separate worker with private pipes, even
when two workers have identical grants. Configure all resources before
`broker_only` or `stage_trust_unit`. Both consume and pin those channels.
Further resource changes or an isolation error fail startup.

For native libraries the trusted loader passes an ordered, approved set to
`TrustUnit::review` and consumes that proof with `stage_trust_unit`. One
library uses `Consent::Alone`. Two through eight require explicit
`ShareMemoryDataAndFailure` consent for the exact set and identical effective
permissions, data access and resource scopes. The maximum is 64 MiB per
library and 128 MiB combined. Approval is checked again after staging.
The adapter receives fixed numeric names and a count. Package and data-file
paths stay with the application. Windows can expose its own runtime paths.

The group loader ties each approval to a verified installation, revision,
activation, application, user and session. The worker has no authority to
choose an identity. For a shared unit the loader must also provide the
same `Supervision::unit_scope()` on every member and the aggregate.
This value represents the full effective authority including pinned files,
peer reachability and data policy. A common publisher or matching list of
operation names alone cannot establish that authority.

A shared worker has one memory space, failure domain and broker identity.
Use separate workers for independent enforcement or private state. Withdrawing
one member retires the whole unit. The owner must rotate the approval on
changes and check every member before any privileged effect. File access
through `FileSet` checks the pinned alias, path, mode and OS file identity.
The SDK pins the opened object for this activation. Replacing a pathname
does not grant the running worker access to the replacement. Inspect the
new object and get approval again. Duplicate file tables require matching
operation scopes along the entire caller chain.
A queued read must bind its original caller chain with `with_authorizer`
and call `read_checked` at execution. Data already delivered cannot be
recalled. A reader can intentionally disclose it through arbitrary output.
Use only independently computed broker events for sensitive peer flows.
`broker_only` and `stage_trust_unit` drain worker stderr without parsing or
recording it. This includes structured logs, claimed audit IDs, worker trace
labels and counts. The supervisor still records host lifecycle events and
failures, with a generic warning for an unsuccessful worker exit. Other
launches retain the usual worker diagnostic protocol. Treat application
replies as untrusted and keep them within their approved trust domain.

## OS boundaries

* Linux uses a new Bubblewrap user, PID, mount, IPC and network namespace
  per process. The private root is read-only. Only a fixed loader/runtime,
  the worker and any sealed library snapshots are staged. A seccomp filter
  permits normal threads while denying new processes, process inspection,
  cross-process handles, namespace changes and kernel keyring access.
  The bootstrap closes unrelated descriptors and consumes its own approval
  socket before execution. A missing filter or namespace fails the launch.
* Windows uses a fresh [AppContainer profile](https://learn.microsoft.com/en-us/windows/win32/api/userenv/nf-userenv-createappcontainerprofile),
  a single-process job and an explicit inherited pipe list. The group
  baseline additionally [opts out of All Application Packages](https://learn.microsoft.com/en-us/windows/win32/secauthz/implementing-an-appcontainer).
  The host checks the suspended worker's user, session, package SID, integrity,
  elevation, capabilities and job. Locked images live on an ACL-capable
  local volume under the per-launch package SID. Windows can supply private
  writable profile storage. Do not treat it as persistent SDK state.
* Existing SDK SDL/Qt adapters retain their own runtime mounts or regular
  AppContainer. Direct device workers and privileged native providers cannot
  enter this broker-only group path. The Linux local native video filter
  retains its individual [Landlock and seccomp policy](../../plugins/native/plugin_worker.c).
  That policy can include one approved render node and access to system
  runtime directories. No group membership follows from this device grant.
  Other platforms have no new OS boundary here.

The application remains trusted to select resources, bind files and supply
the original review. Keep reviewed files on a supported local filesystem
with operator-controlled ancestors. Windows requires a fixed ACL-capable
volume. Install an independent copy of package files there. The Windows
launcher rejects hard links and reparse points. The policy does not provide
CPU or GPU quotas, eliminate timing channels or protect against privileged
OS administration. Test results apply to the worker fixtures and the OS
versions exercised. They do not establish device or live-session parity.

## Separate Windows roles

The CPU encoder takes the child ends of two dedicated pipes under an
identified, live `User` approval for `encoder`. The host owns the other ends
and enforces deadlines. Device, file, peer, client and network endpoints
cannot accompany this channel. Ordinary private state and settings still
require their own approvals. No GPU textures or device handles cross it.

`windows::eligible_user_session()` checks the trusted sender's ordinary,
interactive, medium-integrity Windows identity and station. Treat an error
as ineligible. This check grants no delivery rights. Keep the signed
worker, source, session and generation checks in the trusted host. A token
cannot establish that a particular frame remains safe to deliver after a
desktop transition. Recheck the trusted source before every delivery.

Offscreen Qt scenes and SDL media adapters may still require USER32 during
DLL initialization. Windows chooses the worker's
[window station](https://learn.microsoft.com/en-us/windows/win32/winstation/process-connection-to-a-window-station)
in the current session. The SDK neither switches sessions nor grants
desktop access. In the tested noninteractive SSH session a headless
AppContainer ran successfully, while importing USER32 prevented startup.
Keep that failure local to the affected worker. Do not retry natively.

## Run the qualification

Run from the SDK root. Linux requires Python 3, `libseccomp.so.2`,
Bubblewrap and usable user namespaces. The adapter test requires a C compiler.

```sh
cargo test --locked --manifest-path host/Cargo.toml -p streaming-sandbox --features security
cargo test --locked --manifest-path groups/Cargo.toml --test workers
cargo test --locked --manifest-path groups/adapter/Cargo.toml -- --nocapture
```

On native Windows x64 use a normal desktop account and PowerShell with
either Rust MSVC and Visual Studio C++ x64 build tools or Rust GNU and
MinGW-w64 GCC on PATH. The script runs the OS, group
and adapter tests and excludes the separately authorized elevated fixture.

```powershell
pwsh -NoProfile -File .\scripts\test-sandbox-groups.ps1
```

Add `-RequireUser32` to require USER32 initialization by an AppContainer
in the current environment. The focused test below checks that prerequisite
without launching Qt, opening a window or modifying the environment.

```powershell
cargo test --locked --manifest-path host/Cargo.toml -p streaming-worker-windows --lib -- --ignored restricted_user32_initialization --nocapture
```

The [OS fixture](tests/isolated_group.rs) uses marker bytes to test independent
staging, private state, same-name file grants, direct access denial,
revocation and recovery. Its [diagnostic checks](tests/support/diagnostics.rs)
compare ordinary and broker-only workers under a large stderr write and
confirm the host still reports an unsuccessful exit.
The [CPU transport test](tests/support/cpu_media.rs)
verifies a transformed payload and preserved timestamps without encoding.
The [Windows launcher tests](windows/src/tests.rs) also check peer process
handles, profile storage and staged files. The [adapter tests](../../groups/adapter/tests)
load actual independent libraries.
A cross-target compile cannot establish native Windows enforcement.

Run [the signed SDK interaction tests](../../host-plugins/tests/signed_interactions.rs)
from the SDK root on Linux or Windows. The host signs an independently
built SDK example, approves each role in a temporary database, and verifies
capture metadata, paired-client callbacks and catalog visibility through
the production worker registry. Set `STREAMING_TEST_HOST_WORKERS` to the
directory containing the built example. With Cargo's default output path,
use `$env:STREAMING_TEST_HOST_WORKERS = "$PWD/host/target/debug/examples"`
in PowerShell or the export below in a POSIX shell.

```sh
cargo build --locked --manifest-path host/Cargo.toml --features worker --example signed_interactions_worker
export STREAMING_TEST_HOST_WORKERS="$PWD/host/target/debug/examples"
cargo test --locked --manifest-path host-plugins/Cargo.toml --test signed_interactions -- --ignored --nocapture
```

The [paired host tests](../../host-runtime/crates/core/src/tests/client_protocol/scoped.rs)
use loopback TLS and independently built signed examples. Text requests
reach a host-side in-memory service only after route, device, and session
checks. The worker has no direct access to the service's text buffer.
See the [SDK workflow](../../.github/workflows/sdk.yml) for the build and
replay commands.
