# Signed capture, processing and library workers

Use the SDK `worker` feature on Linux or Windows. The host verifies one signed executable per assignment. The worker stays in Bubblewrap or AppContainer. Admin identifies a broker approval level and never elevates the executable.

| Host assignment | Required `streaming.worker` v1 operation | Worker entry point |
| --- | --- | --- |
| `source` | `capture` | `isolated::publish_capture` |
| `admin_source` | `capture.admin` | `isolated::publish_capture` |
| `observe` | `capture.read` | `isolated::publish_observer` |
| `admin_observe` | `capture.read.admin` | `isolated::publish_observer` |
| `process` | `process` (User) | `isolated::publish_processor` |
| `"library"` | `library` | `isolated::publish_library` |

Use a User assignment for frames the user has authorized the host to share. For an administrator-controlled source, the trusted host must select the matching Admin assignment and the operator must approve it locally. The plugin cannot select a desktop. A source implements `CaptureProvider<Frame = isolated::Picture>` and supplies frames from its own authorized resources. To receive existing desktop pixels, attach an observer or processor to the host's approved capture path. The original `observe` grant still delivers metadata only.

## Publish a read-only observer

```rust,no_run
use streaming_host_sdk::isolated;

fn main() -> std::io::Result<()> {
    isolated::publish_observer(|picture, decision| {
        let _first_pixel = &picture.pixels[..4];
        decision.fulfill(());
        Ok(())
    })
}
```

Sign this manifest with the executable.

```json
{"version":3,"drivers":[],"privileges":{"level":"user","required":[
  {"interface":"streaming.worker","major":1,"operation":"capture.read"}
]}}
```

Keep the deployment file under operator control. Use a distinct resource ID for each source, seat and client assignment. Change it when the source or authority changes. The ID records a deployment boundary. The host must match the actual source before attaching the hook and drop the provider on disconnect or replacement.

```json
{
  "package":{"id":"example.scope","executable":"worker","signature":"worker.sig","pinned_key":"publisher.pem"},
  "config":{"assignment":{"observe":{"width":1920,"height":1080,"format":"Bgra8"}},"resource":"seat-one.output-one"}
}
```

Run `streaming-host-module-state review-assigned DATABASE CONFIG.json` and review the exact package and resource scope. A privileged Linux host must also set `config.account` to a non-root `{"uid":…,"gid":…}`. Omit it on Windows. Use `decide-permissions` locally for Admin approval.

In the host, use `streaming_host_plugins::interfaces::assigned::Config::load`, then `config.review(&module, db)` and `config.open(&module, db)`. Pass the result to the existing capture or library trait consumer. For an observer or processor, call `provider.frame(&mut picture, &mut decision)` or `provider.append(&mut hooks, project, commit)`. The host supplies a projection from its own frame type and a commit callback for processors. Copy only active tightly packed pixels. An observer cannot replace a frame. The adapter discards a failed edit and retires the optional hook. This synchronous copy path supports Bgra8, Rgba8, Rgba16Float and Rgb10A2, at most 8192 per axis and 128 MiB per picture. It does not import native textures or DMA-BUFs.

## Windows desktop capture with D3D11

Run the trusted capture host and call `config.open` in the approved user's interactive session. A service or SSH shell in session 0 can have its own DXGI factory and still be unable to enumerate the user's display. A child launched there inherits that session. Never fall back to a native worker, change users, or grant desktop access to the plugin.

1. Pin the intended output using the host's existing monitor selection. In Amaterasu, resolve `CaptureOutput::native_adapter()` in that session and use the returned LUID when reviewing the GPU grant. Recheck it on every new session. Bind the deployment resource to this user, seat, client and output.
2. For an observer, approve `capture.read` or locally approve `capture.read.admin`, plus `gpu`. In the trusted host, call `streaming_host_windows_capture::DesktopPictures::open(&output, layout, Some(&approved_luid), &context)` with the approved BGRA8 layout. Use `None` only for CPU-only deployments. Check the capture outcome, then call `provider.frame` for each returned picture. Retire both providers on session or output replacement.
3. In the signed worker, call `gpu::d3d11()` once and retain the device and immediate context on the observer thread. The host copies active pixels over its private pipe. The AppContainer owns its textures. No desktop handle or native surface crosses the pipe.

For Amaterasu hardware qualification, use an ordinary PowerShell terminal on an unlocked desktop with nonuniform content. This opt-in test captures the primary monitor in memory. It signs a temporary test executable and uses an isolated approval database. It never approves installed packages.

```powershell
$env:STREAMING_TEST_LIVE_DESKTOP = '1'
try {
    cargo test --locked --manifest-path sdk/host-runtime/Cargo.toml -p streaming-host-windows-capture --test live_desktop
} finally {
    Remove-Item Env:STREAMING_TEST_LIVE_DESKTOP
}
```

Check for both User and Admin verification messages. The test skips capture without the environment variable.

## Additional capabilities

- Bind optional top-level `files` by alias and access mode. Use `state::worker::private()` for worker state and file calls. Each file still needs a matching grant. A Windows CPU encoder can read a named, pinned input through the private pipe. The host rejects writable bindings, separate GPU and network channels for this role.
- For `config.peers`, use `open_with_network` with the host's existing network authority. Each destination needs a signed grant. Capture plus networking requires separate combination approval.
- For `gpu`, set `config.gpu` to the selected Linux render node or Windows `dxgi:hhhhhhhh:llllllll` LUID in lowercase hex. Call `gpu::render_node()` on Linux or `gpu::d3d11()` on Windows. These helpers select one adapter. AppContainer and the driver determine which graphics APIs are available. The selector does not enforce OS-wide GPU isolation.
- For Steam discovery, set `STREAMING_STEAM_LIBRARY_PROVIDER` to the operator file with `"assignment":"library"`. Return Steam IDs. The adapter removes host paths and ignores claims of user-selected artwork. Library metadata is bounded to a 2 MiB reply and artwork to the smaller of 16 MiB and the caller's limit. Discovery conveys no launch authority.
- For video encoding use `encoder::worker::publish` and `review-encoder` with a separate User encoder package. Windows uses CPU frames over private pipes. Linux also supports DMA-BUF. Encoder configuration puts the selector in `media.gpu`.
- For typed callbacks and decorators use [signed layers](owner-interfaces.md) and `interfaces::worker::layer::wrap_method`. The host retains the continuation and checks each operation. Native Rust closures and borrowed handles stay inside their originating process.

## Advertise a paired launch target

The [example resolver](../host/examples/launch_target.rs) uses the linked [studio contract](../examples/render/host.rs). Build with the worker feature and sign the executable with the [v2 manifest](../host/examples/launch_target.manifest.json). Use the [operator binding](../host/examples/launch_target.json) and review it with `review-assigned`. Set `STREAMING_LAUNCH_TARGETS` to the platform-separated list of approved configuration paths before starting the host.

The sole User operation `launch.resolve` returns an opaque key or no offer. The host retains the provider, feature, client, namespace and version. Each resolution has a 100 ms IPC deadline. A target cannot request private defaults, drivers, files, network or GPU access. A missing decision, changed contract, unavailable worker, invalid key, revoked grant or timeout suppresses the advertisement and rejects the selected route. Reapprove if needed and restart the host to open a fresh instance. No launch grant follows from an advertisement.

Linked and isolated registrations share paired discovery, target-specific serverinfo, preflight, reservation and PLAY checks. A paused application retains its original provider instance, key and owner. An unversioned resume cannot acquire it. Filters can stack independently. Only the selected application reservation uses the existing exclusive admission checks. No resolver receives a desktop, application command, credential or network address. This is independent of any controller or managed desktop assignment.
