# Viewer hooks, timing and linked actions

Open domain `viewer` with `{}` for the default configuration. The optional
configuration keys are `hooks`, an ordered array of up to 32 local identifiers,
and `contract`, a locally registered [launch target](../launch-targets.md).
JSON values use UTF-8. Malformed input returns `STREAMING_INVALID`, malformed
callback output returns `STREAMING_FAILED`, and unknown methods or missing
required registrations return `STREAMING_UNSUPPORTED`.

## Presentation

Call `present` with raw frame bytes. The peer receives each configured
`viewer.hook.<identifier>` in order. A hook returns one of these binary replies.

| Bytes | Meaning |
| --- | --- |
| `00` | Skip this frame and stop |
| `01` | Accept the handoff and stop |
| `02` | Forward the original frame once |
| `03` followed by bytes | Forward the replacement frame once |

The final presenter gets `viewer.present` and returns either `00` or `01`.
The caller receives the terminal byte or the callback error. Acceptance
means handoff only. The frame format is agreed locally by the caller and
peer. This path copies owned bytes and never accepts a native address.
Use the native drawing interface for borrowed GPU resources.

For an application-owned frame, call [streaming_present_v1](include/streaming_present.h)
directly. The hook may call the supplied continuation once on the calling thread
and inspect or override its result before returning. A second call returns
`STREAMING_PRESENT_USED`. Keep the frame, errors and callback contexts alive
in the host language until the function returns. Both callbacks return 0
for skipped, 1 for accepted or a negative error. The Rust wrapper is
`streaming_sdk::presentation::with_present_hook`.

## Timing

| Method | Input | Output |
| --- | --- | --- |
| `runtime.version` | empty, requires `client` or `client-values` | Client runtime package version as a JSON string. The [local model](client.md#read-only-client-decisions) reads the source package version without loading the player. |
| `timing.contract` | empty | JSON string `"presentation-timing/1"` |
| `timing.snapshot` | One [TimingSnapshot](../client/src/timing_feed.rs) JSON record | Normalized snapshot using the SDK contract |
| `timing.layout` | Empty for default or one `stats-layout/1` JSON object | Six raw bytes, scale followed by five row IDs, zero padded |
| `timing.layout.parse` | One required `stats-layout/1` JSON object | Same six bytes, with empty input rejected |

For example, a layout of
`{"contract":"stats-layout/1","scale_percent":130,"rows":["flip_minus_target","cpu_prepare"]}`
returns decimal bytes `130 2 4 0 0 0`. Timing records are supplied by the
caller. Use a JSON integer type capable of preserving 64-bit counters.

## Linked actions

Open with a local registration such as the following.

```json
{"contract":{"provider":"studio","feature":"review","client":"core.review","version":2,"namespace":"review"}}
```

Call `actions.describe` with a paired advertisement and local settings.

```json
{"feature":{"provider":"studio","id":"review","client":"core.review","version":2,"capability":"mix"},"settings":{}}
```

A mismatched registration returns JSON `null`. Otherwise the local peer
receives `viewer.actions.describe` with the typed request and returns
`null` or a menu. Missing settings become `null` and preclude executable actions.
The peer selects only recognized capabilities. A menu must match the
local contract and advertised source and pass the SDK's menu checks.

```json
{
  "contract":{"provider":"studio","feature":"review","client":"core.review","version":2,"namespace":"review"},
  "source":"mix","message":"","configure":false,
  "actions":[{"id":"listen","label":"Review the mix","target":"mix","port":null,"primary":false,
              "preference":["listen","Use review mode on this host"],"focused":false}]
}
```

`actions.valid` takes a menu and returns the SDK's structural validation
boolean. The [application domain](application.md) exposes shared launch
contract helpers. The launcher still verifies pairing and destination
before execution.

## Plugin metadata

These operations use the [shared dependency resolver](../host/shared/plugins.rs).
They perform no network requests and grant no permissions.

| Method | JSON input | JSON result |
| --- | --- | --- |
| `plugins.resolve` | `{"plugins":{"id":Plugin},"query":["consumer","provider"]}` with optional query | `plan` plus direct `depends` boolean or null for no query |
| `plugins.status` | Object with `source`, `requirement`, `optional`, `status` and optional `id`, `version` | Caller-supplied report with the SDK's releases URL |
| `plugins.unique` | JSON object | Keys in sorted order, rejecting duplicate top-level keys |
| `plugins.validate` | Plugin declaration | JSON null on success, invalid status on failure |
| `plugins.dependencies` | Plugin declaration | Extracted links without identity or version validation |
| `plugins.links` | Plugin declaration | Validated dependency links |
| `plugins.inspect` | `[links,id,managed,url]` | `valid`, `identifies`, `required` pairs and `all` triples including optional flag |
| `plugins.matches` | `[range,version]` | Version match boolean |
| `plugins.pin` | Object with `source`, `version`, `commit`, `sha256` | Validated, normalized pin |
| `plugins.canonical` | URL string | Canonical identity or null |
| `plugins.repository` | URL string | Repository part of identity |
| `plugins.release_redirect` | `[request,from,to]` | Release redirect policy boolean |
