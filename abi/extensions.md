# Host extension registry

Open `extensions` with the `managers` feature in the trusted host. A registration can launch verified workers or edit persistent settings. Keep the handle and the policy files under administrative control. The peer supplies trusted host callbacks and runs with the process's privileges. Never pass a plugin-controlled graph path, observer path or database path to this endpoint.

All config fields are optional. The default `{}` creates a private in-memory manager. Set `database` to an absolute path to persist overrides across opens. On Linux and Windows, `graph` selects an absolute [session configuration](../host-plugins/owner-interfaces.md) path. The SDK validates the configuration and registers the signed session hooks using its standard worker account, trust checks and network broker. Set `monitor` to true to install the read-only primary session view. Workers still require the corresponding grant. The name arrays `listeners` and `input_hooks` accept up to 32 local identifiers each and require a peer.

## Sessions

Use one endpoint per independently managed session. `is_empty` tests for session registrations. `begin` accepts `{"stream": …, "remaining_ms":1000}` with a negotiated [StreamInfo](../host/src/session.rs). Use a unique generation per attempt. It returns the watched session ID, merged plan and preferred encoder. Inactive registries return nulls. The host retains control of device permissions, backend selection, admission and retirement.

For each configured listener the SDK invokes `extensions.prepare/NAME` with StreamInfo and `extensions.event/NAME` with SessionEvent. Return a serialized SDK Completion, for example

```json
{"result":{"Ok":{"rumble_percent":75}},"decision":{"disposition":"Fulfilled"}}
```

Use `{"Ok":null}` for an event result. Listener threads share a 100 ms planning budget and skip planning near the launch deadline. Notifications are best effort. Callback contexts must remain safe for concurrent calls until the last SDK release, including queued notifications after close.

* `info` and `plan` read the frozen metadata and validated plan. `application` takes a JSON array of application phases and suppresses consecutive duplicates within the batch.
* Send `activate`, then `connected` at their actual lifecycle boundaries. Use `pause` to retain the watch, then `begin` with the same session ID and `resuming:true`. A successful `connected` hands off the retained watch. `finish` ends only the latest attempt. `release` also retires any paused watch. `monitor` returns the primary snapshot when enabled.
* `input` accepts one [InputEvent](capture.md) and returns the event to deliver. `feedback` accepts and returns an array of gamepad feedback. Controller plan edits and registered hooks execute through Bindings. A peer transforms input via `extensions.input/NAME` in registration order and feedback via `extensions.feedback/NAME` in reverse order. Return a same-type JSON value. Only the caller performs device I/O.

## Settings-backed byte stages

1. Use `stage.register` with `{"id":"gain","title":"Gain","fields":[]}` to create the settings page and optional processor together. The SDK provides the disabled-by-default enabled field. Registration and `stage.snapshot` (JSON ID string) return the current settings snapshot.
2. Use `stage.save` with `{"id":"gain","revision":0,"values":{"enabled":true}}`, substituting the observed revision. An active stage keeps its frozen settings.
3. `stage.open` retires the previous instance, then opens enabled processors in registration order. Each `extensions.open/ID` callback receives the validated snapshot. Return success to acquire the processor, or an error to skip it. The SDK calls `extensions.close/ID` with empty input on retirement. Failed factories own their partial cleanup.
4. `stage.process` accepts and returns raw bytes. Each `extensions.process/ID` receives the previous buffer. Reply with a single-line JSON Completion, a newline byte and the output bytes. Use an event-style completion for success. Report failure with an Err result and an explained FailOperation decision. A missing or contradictory decision triggers the SDK contract diagnostic. An unsuccessful item is discarded and the offending processor retires before the next call.
5. `stage.open` and `stage.status` report active ID/revision pairs, skipped registrations and the last processing decision or failure details. `stage.close` drops the stack. Existing registration settings remain available.

## Linux capture observers

`observers.load` accepts an absolute path as a JSON string. It uses the configured signed observer packages and their settings, returning the active count. `observers.observe` takes a [metadata observation](../host/src/interfaces/capture_observer.rs) and returns the remaining count. Pair before and after calls by source and attempt, including idle and failed captures. The SDK reverses observer order after capture and retires failed observers independently. `observers.close` drops them. Pixel buffers stay with the provider.

This adapter handles caller-driven input, feedback, byte stages and metadata. Native capture and encoder frame ownership remain with the corresponding provider adapters. Graph loading uses the default signed-worker policy and does not install application-defined built-in routing factories.
