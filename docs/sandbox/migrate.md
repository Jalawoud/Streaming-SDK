# Move a plugin into a sandbox

Start with one installed plugin and exercise its main function with every optional peer removed. Keep the ordinary result useful. If an essential grant is absent, report the affected operation and stop that operation. A missing worker, bad image, failed handshake or refused grant must never select a native fallback.

## Pick the operation you need

| Existing dependency | Sandbox interface | Working example |
|---|---|---|
| Function pointer into another plugin | Discover a versioned method and exchange bounded values. Copy each reply before returning. | [Meter and Panel](../../groups/adapter/README.md) |
| Shared status file or memory region | Grant publication and subscription separately. Read the latest snapshot on join, then read after the last sequence. Resynchronize on a gap. | [Scoped topics](../../groups/README.md#file-boundaries-and-data-flow) |
| Viewer settings, graphs or stream controls | Use a hook and matching protocol declaration. Request the exact read scopes and live fields. Apply a change only after the trusted review succeeds. | [Controls and Meter](../../client/examples/viewer/README.md) and [viewer protocol](../../runtime/viewer.md) |
| Live PCM or controller callbacks | Request bounded observations separately from local mix, dead zone and feedback proposals. Wait for approval before using each scope. | [Quiet and Center](../../client/examples/viewer/README.md), [controller trim](../../client/examples/controllers/README.md) |
| Bitrate or queue preference | Send just the approved axes to a dedicated worker before connecting. Review the exact ranges and apply them locally for one attempt. | [Stream limits](../../groups/README.md#bound-a-stream-before-connecting) |
| GPU context, decoder surface or presentation clock | Return a [draw plan](../../client/examples/draw/README.md), [decoder policy](../../client/examples/decoder/README.md) or [pacing adjustment](../../client/examples/pacing/cushion.c). The viewer owns the device and checks results. | [Two independent effects](../../client/examples/draw/cooperate/) |
| Controller handles, sensors and motors | Consume scoped snapshots. Return mapping or feedback for the matching token. Discard old tokens on detach. Treat a missing reading as unavailable. | [Controller assist](../../client/examples/controllers/README.md) |
| Native launcher helper, saves or network access | Call the [launcher actions](../../client/qt/README.md#launcher-actions) for the selected library, title or controller list. Refresh handles after a save, restart or topology change. | Tsuki's `examples/providers/controller-launcher` |
| Session, stream or encoder hooks in the host process | Bind the signed worker to the approved deployment. Portable callbacks use separate signed adapters. Keep capture, authorization and resource selection with the host. | [Host worker guide](../../host/sandbox-host.md), [CPU video processor](../../host-plugins/cpu-processor.md) |

## Reuse the binary when the contract matches

An existing library with the current role, ABI and mandatory callbacks can stay on its [role-specific loader](../../runtime/sandbox-providers.md). A supported [portable session](../../host/portable/session/isolated-session.md) or [media observer](../../host/portable/session/isolated-media.md) can keep its library bytes inside a newly approved package. Validate the resulting frame, setting, event or peer response. A missing optional table still requires a rebuild to add its behavior.

For new control methods, export [`streaming_peer_query_v1`](../../groups/adapter/include/streaming_peer.h) or use a scoped `streaming.interfaces.v4` executable. Legacy symbol names, shared files, pointer exchange and unscoped worker protocols need migration. A trusted embedding can use the [same C table](../../groups/adapter/README.md#embed-an-already-trusted-peer) with explicitly provided services.

## Approve and test

1. Declare the supported major, minimum minor, optional dependencies and individual methods. Inspect the installed images, versions, resource selectors and grants with `tsuki plugins peers-v1 inspect` or `vibeshine-core plugins peers-v1 inspect`. Follow the [two-plugin walkthrough](../../groups/README.md#try-two-libraries) to approve and run a reviewed group. A live stream needs its own [explicit connection](../../runtime/sandbox-providers.md#a-dedicated-control-hook).
2. Use one worker per installation. Share a process only with explicit consent to share data, memory and failure risk, identical effective authority and no private-state requirement. Keep file access and receipt of file-derived data separate. For confidential status, use the broker's independently computed active state.
3. Submit work from a control thread. Bound queues and deadlines. Handle denial, peer removal, cancellation and withdrawal before reading a result. Reopen the group after an update and review changed grants. Avoid automatically repeating a possibly completed effect.
4. Run the same image alone, with each peer absent, together, after withdrawal and after restart. Compare against the trusted control using a deterministic output. Add or update the [operation review](README.md) when a declaration or transport changes.
