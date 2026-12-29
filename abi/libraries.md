# First-party catalog providers

Build with `host-api,host-protocol-values` for read-only metadata or
`host-modules` for the full provider interface. Open `libraries`.
The [operation catalog](contracts/libraries.tsv)
lists payload kinds. Pass zero bytes for an empty request. Use UTF-8 JSON for
other requests. Keep the handle in trusted host code and close it on its
opening thread. Closing releases the provider scopes, pending router transfers,
Steam root history and diagnostic peer.

For read-only metadata pass `{}` with no peer. This build returns the two
versioned descriptors, Apollo schema, detection, ID checks, built-in tiles,
mode parsing, rate rules and grant projections. It can also count leading
remote controls, return legacy UUIDs and check reserved titles. It neither
starts providers nor accepts a caller, Steam roots or diagnostic callbacks.
The linked `bridge.catalog` lists only those methods.

The full provider build also accepts configuration for protocol dispatch
and the local Steam provider. For example

```json
{
  "protocol_caller": "builtin:moonlight",
  "steam": {"roots": ["/srv/games/Steam"]}
}
```

Only the host can choose the authenticated caller and trusted Steam installations.
Never take either field from a client or worker. Feed these helpers only
host-filtered public metadata. The host owns real app lookup, visibility,
enrollment, session generation checks, permissions and launch decisions.
A proposed tile, command string or protocol reply grants no authority.

## Protocols

`remote.descriptor` and `apollo.descriptor` return the SDK worker interfaces.
`remote.dispatch` and `apollo.dispatch` use separate in-process
[client routers](../host/src/client/worker.rs). Supply an operation from that
descriptor and its normal SDK payload, for example
`{"operation":"describe","payload":null}` or
`{"operation":"validate","payload":{"fallback_mode":"1280x720x59.94"}}`.
The caller is fixed at open. The router checks the identity, payload bounds
and operation-specific decision. Use only visible entries in a page and
keep its end within `total`. Restricted pages have no entries, total or current
target. The host must verify declared routes and grants before acting on an
action reply. See the [protocol contract](protocol.md) for operation types,
segmented requests and paged artwork.

Dispatch, `steam.discover` and `steam.artwork` return JSON completions. Inspect
`result.Ok` or `result.Err` even when the C status is zero. A successful
`result.Ok` may be null or have a fallback. Check `decision.disposition` and
retain `decision.explanation`, including any audit ID. To receive additional
diagnostics set `"diagnostics":true` and register a peer. It receives
`libraries.diagnostic` with `{"module":...,"event":...}` and should write
one empty reply. A failed sink cannot change the decision.

## Remote sessions

`remote.control` accepts one selector in `by`. Use `{"id":2147483606}`,
`{"uuid":"9a1c5a25-58fe-40e0-b9aa-7d3f00000006"}` or
`{"action":"input"}`. For example
`{"by":{"action":"input"},"hidden":["input"],"reconnect":true}`
returns the canonical `entry` with `id`, `uuid` and `name`, plus `action`,
`system_key` and `available`. A hidden launcher stays available for a
reconnect. Unknown IDs or UUIDs yield null. Actions are `resume`,
`disconnect_monitor`, `disconnect_input`, `terminate`, `monitor`, `input`
and `running_game`. `remote.legacy_session_uuids` provides migration
identities and `remote.reserved_title` checks a title string.

Send `remote.catalog` the verified [session facts](../host/src/client/controls.rs)
and any occupied app IDs. Omitted facts default to false or empty.

```json
{
  "facts": {
    "game": true, "view": true, "launch": true,
    "running": {"id":42,"uuid":"game","name":"Example"}
  },
  "occupied": [1073741866]
}
```

The result contains `entries` and `leading`, the number of entries that
precede the ordinary library. Only supply `running` when the caller may
see and join that app. The host must still bind the proposed alias to the
caller and the live game generation. To compute the boundary on a different
list, send `remote.leading_controls` the same `facts` and an `entries` array.

## Apollo compatibility

- `apollo.schema` returns the settings declaration. `apollo.detect` takes
  a path and string fields, for example
  `{"path":"/launch","fields":{"mode":"1920x1080x59.94"}}`.
  Supply only a presence marker for `otpauth`, never an invitation secret.
  Recognition selects a dialect. `apollo.is_uuid` checks string syntax.
- `apollo.parse_mode` maps that mode string to dimensions and a refresh of
  59940 mHz. Invalid modes yield null. Send
  `{"launch_millihz":59940,"active":true,"limit_framerate":true}`
  to `apollo.rules` for ordered, first-match rate ranges.
- `apollo.grants` takes numeric `grants` and `mask`. It returns `allows`
  for any matching bit plus effective `view` and `catalog` access.
  The device policy from `describe` lists the flag values.
- `apollo.special` checks a numeric synthetic ID. Only ask `apollo.tile_png`
  for a resolved built-in, including the desktop. An unknown ID returns
  zero bytes. A real app keeps priority on an ID collision.

## Steam

Use `{"steam":{"roots":["/srv/games/Steam"]}}` for explicit absolute Steam
or steamapps paths. The SDK follows their Steam library indexes to secondary
installations. Choose trusted indexes and paths. An explicit empty list
disables automatic discovery. Alternatively, `{"steam":"default"}` enables
current-user detection under the SDK's platform and service checks and
allows `steam.default_roots`. Omitting `steam` disables local reads.

- `steam.discover` returns a snapshot with `coverage`, `source_location`
  and `entries`. Only `Complete` permits inferring removals. Keep previous
  entries for `Absent` or `Partial`. The default provider remembers previously
  detected roots so a missing library can degrade a later scan.
- `steam.scan` directly scans the selected roots or freshly detected defaults.
  It returns `complete`, the first warning or null, and games with numeric
  `app_id`, `name`, `install_directory`, `kind` and optional Unix `last_played`.
  An empty root set can yield a complete empty raw scan. Use the provider
  snapshot for synchronization. Keep paths private to host administration.
- `steam.artwork` takes `{"id":"42","max_bytes":1048576}`. An ordinary miss
  yields `{"Ok":null}` inside `result`. A hit has `artwork.bytes` as an array
  of octets, `artwork.mime` and `provenance` of `UserOverride` or `Provider`.
  Both caller and provider byte limits apply.
- `steam.launch_command` accepts a JSON string such as `"42"` and returns
  the platform launcher text. Invalid IDs and unsupported systems yield
  null. This pure projection never starts Steam. Only the trusted application
  launcher may decide to launch a host-resolved ID.
