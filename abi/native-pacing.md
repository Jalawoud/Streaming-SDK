# Pacing through a managed peer

Use the [native provider setup](native.md) to authorize `video-pacing/1`, then call `pacing.load` and `pacing.open`. These operations accept ordinary JSON and use the endpoint's peer. They require no native pointer registration. The same policy also supports the existing `pacing.clock` and `pacing.graph` resource methods.

## Capture clock

Pass `true` to `pacing.clock_peer` to install the application reader. The policy may then send `native.pacing.clock` with a host timestamp in microseconds, including zero for a generation check. Return `[offset_us,uncertainty_us,generation]` with a signed offset and unsigned uncertainty and generation. A JSON null reports that the clock is unavailable. The offset converts host time to the local presentation clock as specified in [capture_clock.h](../client/include/capture_clock.h).

A reader runs synchronously on the presenter thread while the policy is handling a call. It cannot be invoked from another thread or after the call returns. Pass `false` to detach the reader. Installing either a resource reader or a peer reader replaces the previous reader. Closing the policy removes the registration.

## Graph callbacks

Pass a single `now_us` value to `pacing.graph_peer`. The SDK captures a graph picture and draws it immediately, forwarding these events to the peer in drawing order.

| Event | JSON input |
| --- | --- |
| native.pacing.label | `[text,x,y,color]` |
| native.pacing.line | `[x1,y1,x2,y2,color,stroke]` |

Use the provider's color value directly. SDK timing graphs store red in the low byte, then green and blue. The peer should return success with an empty reply. The method returns the provider's drawing status or zero when no picture is available. Record the commands in the callback if the UI must render on another thread.

Clock and graph callbacks must return promptly. Avoid reentry into the active endpoint. A malformed clock reply or peer failure makes the enclosing call fail once the provider returns. Remaining peer events for that call are suppressed. Provider-side updates may already have occurred.

## HUD text and optional policy features

`pacing.hud` takes `[now_us,effective]` or `[now_us,effective,capacity]`. It returns `{"text":"…","stats":[…]}` from a single snapshot. Use 0 for raw statistics or 1 to apply the effective plan when supported. The 18 unsigned stats fields follow StreamingPolicyStats in [policy_stats.h](../client/include/policy_stats.h). The default text buffer holds 1024 bytes. Choose 1–65536 bytes including the NUL terminator. Text must be terminated UTF-8. The existing `pacing.snapshot` returns just the stats array.

After opening, inspect `pacing.capabilities`. It now includes individual flags for `gpu_service`, `queue_horizon`, `score` and `effective_plan`. A feature may disappear when a provider declines the current mode. An unavailable optional operation reports UNSUPPORTED. A provider with score support may also lack enough current evidence to return a score.

* `pacing.effective_plan` applies the optional callback directly to an existing 18-field stats array. The reply is the updated array.
* `pacing.capture_base` takes `[now_us]` and returns the seven StreamingCaptureStats values from the ordinary capture callback.
* `pacing.capture_window` takes `[now_us]` and requires the optional window callback. The result adds a validity flag and four StreamingCaptureWindow values. Use the window only when the flag is nonzero.
* `pacing.capture_stats` automatically prefers the window callback when available and keeps its original 12-field reply.

Close with `pacing.close` to reuse the loaded stack or `pacing.unload` to release both.
