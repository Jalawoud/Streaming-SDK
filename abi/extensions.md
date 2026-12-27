# Host extension registry

Open `extensions` with the `host-managers` feature in the trusted host. A registration can launch verified workers or edit persistent settings. Keep the handle and the policy files under administrative control. The peer supplies trusted host callbacks and runs with the process's privileges. Never pass a plugin-controlled graph path, observer path or database path to this endpoint.

All config fields are optional. The default `{}` creates a private in-memory manager. Set `database` to an absolute path to persist overrides across opens. Alternatively, pass a trusted `manager` or `database` owner exported by [managers](managers.md) to `streaming_open_shared_v1`. A manager shares the same live registrations and database, while a database shares persistent records only. Supplying two storage sources is an error. On Linux and Windows, `graph` selects an absolute [session configuration](../host-plugins/owner-interfaces.md) path. The SDK validates the configuration and registers the signed session hooks using its standard worker account, trust checks and network broker. Set `monitor` to true to install the read-only primary session view. Workers still require the corresponding grant. The name arrays `listeners`, `application_hooks`, `input_hooks` and `media_hooks` accept up to 32 local identifiers each and require a peer.

Set `require_session_hooks` to true on Linux or Windows to open a dedicated SessionPlugins listener and fail registration if neither session hook is declared in the graph. The default shared graph accepts services without session subscriptions. A graph uses the SDK’s standard signed-worker policy. The caller cannot add grants by naming a hook.

Set `diagnostics:true` with a trusted peer to receive session, provider scope and observer records at `extensions.diagnostic`. The input is a serialized SDK Diagnostic. A dropped diagnostic never changes whether a planning contribution is valid. The stage registry uses the manager's own diagnostic factory.

A sealed [broker](broker.md) `graph` owner can supply existing built-in or signed providers at open on Linux and Windows. The issuer must already have the `moonlight` identity, both hook and participant grants for every declared session subscription, and no fixed PLAY scope. A sealed graph cannot be combined with a graph path, monitor registration or dedicated listener selection. Subscription keeps the graph alive after the issuer closes.

## Sharing sessions and providers

Use `streaming_share_v1` on the idle host and open another `extensions` endpoint on the receiving thread with `streaming_open_shared_v1`. Share only with trusted host threads. Each endpoint stays on its opening thread. A shared owner or a receiving handle can outlive the original handle. Release owners after use.

* Export `registry` and import it with `{}` for another independently managed session. It reuses the same listener mailboxes, monitor, graph identity and grants, diagnostic sink and hook factories. Calls to those factories still use their original peers. Graph, monitor, diagnostics and registrations cannot be replaced at import. This owner carries no settings manager, observer set, stage, paused watch or active generation. Supply a separate manager owner for shared settings. A receiving peer handles its own host operations such as acquisition and encoding. Set `secondary:true` at `begin` for a concurrent secondary viewer on Linux or Windows to preserve the primary monitor.
* After `begin`, export `bindings` and import it alone with e.g. `{"provider":"input"}`. Select `input` (includes feedback), `audio`, `encoder`, `application` or, on supported platforms, `capture`. Each open installs a fresh selected provider on that thread using the original metadata, plan and factories. Only `info`, `plan` and that provider's operations are available. No planning runs again. Watch, monitor controls, registry export and storage remain with the session owner. A receiving peer handles the encoder or capture host callbacks. Close to unwind that provider's resources. Close providers at retirement since the owner retains the frozen generation independently.
* Choose either the application provider handle or the session's inline `application` operation for one launch to avoid installing resources twice. Keep an application handle across pauses and resumes. The host remains responsible for target reservation and permissions before installation.

## Sessions

Use one endpoint per independently managed session. `is_empty` tests for session registrations. `begin` accepts `{"stream": …, "remaining_ms":1000}` with a negotiated [StreamInfo](../host/src/session.rs). Use a unique generation per attempt. On Linux and Windows, optional `secondary:true` disables monitor writes for the new attempt on a cloned registry. The primary monitor remains readable. It returns the watched session ID, merged plan and preferred encoder. Inactive registries return nulls. The host retains control of device permissions, backend selection, admission and retirement.

For each configured listener the SDK invokes `extensions.prepare/NAME` with StreamInfo and `extensions.event/NAME` with SessionEvent. Return a serialized SDK Completion, for example

```json
{"result":{"Ok":{"rumble_percent":75}},"decision":{"disposition":"Fulfilled"}}
```

Use `{"Ok":null}` for an event result. Instead of a name string, supply `{"name":"stats","cleanup":true}` in `listeners` to opt into `extensions.cleanup/stats` with empty input and a success acknowledgement. The SDK calls cleanup once on the listener thread when the last registration, watch and binding retire. A cleanup error is diagnostic only. Listener threads share a 100 ms planning budget and skip planning near the launch deadline. Notifications are best effort. Callback contexts must remain safe for concurrent calls until the last SDK release, including queued notifications after close.

* `info` and `plan` read the frozen metadata and validated plan. `application` takes a JSON array of application phases. The first valid batch opens the application scope. Pass `[]` after reserving the target and before launch to acquire resources without reporting a phase. Consecutive duplicates are suppressed across batches, including a resumed session. The callback keeps the original launch generation and scope through pause and unsuccessful resume until final retirement.
* For each `application_hooks` name, `extensions.application.open/NAME` receives StreamInfo. Success schedules `extensions.application.close/NAME` with the same metadata in reverse acquisition order. Replies are ignored except for error status. A failed factory owns partial cleanup for resources without deferred releases. The SDK continues with the remaining hooks. Closing the handle or releasing the application runs cleanup on its owner thread.
* Send `activate`, then `connected` at their actual lifecycle boundaries. Use `pause` to retain the watch, then `begin` with the same session ID and `resuming:true`. A successful `connected` hands off the retained watch. `finish` ends only the latest attempt. `release` also retires any paused watch. `monitor` returns the primary snapshot when enabled.
* `input` accepts one [InputEvent](capture.md) and returns the event to deliver. `feedback` accepts and returns an array of gamepad feedback. Controller plan edits and registered hooks execute through Bindings. A peer transforms input via `extensions.input/NAME` in registration order and feedback via `extensions.feedback/NAME` in reverse order. Return a same-type JSON value. Only the caller performs device I/O.

## Provider context and scoped factories

During each `extensions.prepare/NAME`, `extensions.event/NAME`, `extensions.application.open/NAME` and stage `extensions.open/ID` callback the trusted peer can call [worker services](state.md#one-shot-worker-execution) with `streaming_service_v1` on the invoking thread. This uses the actual SDK provider context for that listener, application or stage. It exposes cancellation, resource reservation, diagnostic logging, deferred cleanup and helper queues. Helper names and send operations are local to one invocation. Use distinct cleanup labels for concurrent scopes. The peer receives `worker.cleanup` with a JSON label when the scope retires and returns null or a cleanup failure. Register releases immediately after acquisition so partial opens unwind too.

To opt into factory callbacks for an input or media group, replace its string identifier with a scoped registration. For example

```json
{"input_hooks":[{"name":"keys","scoped":true}],"media_hooks":["simple",{"name":"effects","scoped":true}]}
```

* Each selected stack invokes `extensions.input.open/keys`, `extensions.audio.open/effects`, `extensions.encoder.open/effects` or `extensions.capture.open/effects` with StreamInfo before installing the transform. The same worker services are available. A failed open skips that group's transforms for that stack and records a warning. Input and feedback install together. String identifiers retain the transform-only protocol.
* A successful open schedules the matching `.close/` callback with the same StreamInfo, for example `extensions.audio.close/effects`. Close precedes the cleanup steps registered inside that open because the SDK unwinds in reverse acquisition order. Open and close use the callback status and ignore reply bytes. Transform, close and cleanup callbacks have no provider service access.
* Inline input and media groups share one scope per attempt and retire on pause, finish or release. A provider opened with shared bindings has its own scope. Application cleanup follows the retained launch. Listener steps run after listener cleanup on final mailbox retirement. Stage steps run when that processor retires, including failed initialization.

## Media stacks

Every `begin` builds fresh SDK audio, encoder and supported capture stacks. Restrict `media_hooks` to trusted code authorized for all three types of data. The first name wraps the later ones. An empty hook reply preserves its input. A callback error fails that operation. The caller still decides fallback. See [encoder frames and native resources](encoder.md) for packet validation and ownership.

* `audio` takes an eight-byte little-endian sequence and nonempty Opus payload, or no bytes for an idle acquisition. For a packet, `extensions.audio/NAME` receives the same layout in reverse hook order with an additional read-only `opus` byte view. Return just the replacement payload to keep the original sequence. The operation returns the final packet with sequence or no bytes for idle.
* `encoder` takes an encoder frame (one JSON line plus binary data). Each `extensions.encoder/NAME` can return a replacement frame before `extensions.encode` encodes it. The latter returns zero or more access units, each prefixed by its four-byte little-endian length and encoded as an encoder Output packet. No units indicates a buffered result. Each `extensions.encoded/NAME` receives this batch in reverse hook order and may return a replacement batch. The operation returns the final batch.
* `capture` passes arbitrary host parameters to `extensions.acquire` inside the actual hook stack. Return no bytes when idle or an encoder frame. The Linux stack requires a DMA-BUF. Windows, macOS and Android use the encoder frame type. Each `extensions.capture/NAME` receives the frame in reverse hook order and can return a replacement. The endpoint calls `extensions.deliver` with the final frame, discards the acknowledgement and reports true for delivery or false for idle.

Frame callbacks borrow CPU pixels, DMA-BUF planes and fences, or registered texture and synchronization objects only for the call. Complete all reads and device synchronization before returning. Never return a callback view as a new owner. Keep any descriptor or registered replacement resource valid until the full operation returns. The bridge keeps frame owners alive through synchronous delivery. Pixel data never enters a signed observer channel.

## Settings-backed byte stages

1. Use `stage.register` with `{"id":"gain","title":"Gain","fields":[]}` to create the settings page and optional processor together. The SDK provides the disabled-by-default enabled field. Registration and `stage.snapshot` (JSON ID string) return the current settings snapshot.
2. Use `stage.save` with `{"id":"gain","revision":0,"values":{"enabled":true}}`, substituting the observed revision. An active stage keeps its frozen settings.
3. `stage.open` retires the previous instance, then opens enabled processors in registration order. Each `extensions.open/ID` callback receives the validated snapshot. Return success to acquire the processor, or an error to skip it. The SDK calls `extensions.close/ID` with empty input on retirement. Deferred releases also run for failed factories.
4. `stage.process` accepts and returns raw bytes. Each `extensions.process/ID` receives the previous buffer. Reply with a single-line JSON Completion, a newline byte and the output bytes. Use an event-style completion for success. Report failure with an Err result and an explained FailOperation decision. A missing or contradictory decision triggers the SDK contract diagnostic. An unsuccessful item is discarded and the offending processor retires before the next call.
5. `stage.open` and `stage.status` report active ID/revision pairs, skipped registrations and the last processing decision or failure details. `stage.close` drops the stack. Existing registration settings remain available.

## Linux capture observers

`observers.load` accepts an absolute path as a JSON string. It uses the configured signed observer packages and their settings, returning the active count. `observers.observe` takes a [metadata observation](../host/src/interfaces/capture_observer.rs) and returns the remaining count. Pair before and after calls by source and attempt, including idle and failed captures. The SDK reverses observer order after capture and retires failed observers independently. `observers.close` drops them. Pixel buffers stay with the provider.

`observers.packages` reads a configuration path and returns the SDK-bounded package list with IDs, drivers and update availability. This inspection performs no verification or launch. `observers.load_plain` omits settings. `observers.load_configured` takes `{"path":"/trusted/observers.json","owner":"camera","settings":true}` and uses the SDK's buffered diagnostics. The other loaders use the endpoint logger. `observers.len` and `observers.is_empty` inspect the standalone set after load.

To bracket actual acquisitions automatically, call `observers.append` with a Source such as `{"connector":1}` after `begin`. The loaded set transfers to the session capture stack and retires with the generation. A new load is required before another append or standalone observation. The SDK sends source and attempt metadata before capture and projects only frame metadata, idle or failure after acquisition.
