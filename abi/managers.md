# Plugin management through the C ABI

Open domain `managers` with the `managers` Cargo feature. These are administrative handles for trusted application code. The caller supplies trusted storage paths and controls repository approval, module installation and operation registration. Never hand these endpoints to untrusted plugins or forward unreviewed requests to them.

All inputs and outputs are JSON except operation data, which uses raw bytes. Methods with no arguments accept an empty span. A malformed request returns INVALID, an unavailable method returns UNSUPPORTED, and an SDK failure returns FAILED with a diagnostic. Host settings and client command failures preserve the SDK problem code as a prefix, e.g. `conflict:`. Reread stale revisions and review changes before retrying.

## Host

Open with `{"kind":"host","database":"/private/app/plugins.db"}`. The containing directory must exist. Add optional `inventory` with the host configuration path to enable the signed update queue. Re-register trusted built-ins on each startup.

| Method | Input | Result |
| --- | --- | --- |
| register_builtin | Object with id, schema and optional peer_edits in host settings format | null |
| catalog | none | Settings entries |
| entry, snapshot | JSON plugin ID string | Catalog entry or resolved settings |
| save | Object with id, numeric revision and values | Updated catalog entry |
| set_enabled | Object with id, numeric revision and boolean enabled | Updated catalog entry |
| updates.status, updates.tick | none | Current queue status, after advancing work for tick |
| updates.request | Object with action (check, download or install) and optional id | SDK request result |
| updates.set_mode | Object with revision and mode (off, check, download or install) | Saved policy |
| installed_bundle | Object with id and trusted config path | Verified installed bundle path or null |

### Linked operations

Supply a peer and call `operation.register` with a definition such as

```json
{"id":"capture","title":"Capture","plugins":[
  {"id":"color","title":"Color","before":true,"after":true},
  {"id":"alternate","title":"Alternate","replace":true}
]}
```

Plugins can include a `fields` array of SDK settings fields. Each plugin is either a replacement or a decorator. Enable decorators with `set_enabled`. Set the provider using `operation.select` with id, revision and provider. New selections and settings apply on next open.

Call `operation.open` with `{"id":"capture","session":null}` or any JSON session value. One operation can be active per endpoint. Each selected plugin receives `operation.<plugin-id>.open` with snapshot and session. Its response is ignored on success. Inspect `operation.status` for provider, revision, decorators, skipped IDs and closed state.

Call `operation.call` with raw bytes. Each callback returns the transformed bytes. The manager orders `operation.<plugin-id>.before`, `operation.<operation-id>.owner` or `operation.<plugin-id>.replace`, then `operation.<plugin-id>.after`. A zero-length response is valid data. Fail the callback to abort that item. There is no idle sentinel in this bytes interface. Call `operation.close` before opening another operation. The SDK sends a best-effort `operation.<plugin-id>.close` notification with empty input when an initialized instance drops.

## Client

Open with `{"kind":"client","id":"org.example.viewer","version":"1.0.0"}`. Optional absolute directories `private_data` and `bundled_plugins` override desktop defaults. Only use trusted application packages for the latter.

| Method | Input | Result |
| --- | --- | --- |
| state | none | Full manager state envelope |
| request | One to four strings in a JSON array, each at most 16 KiB | Original manager protocol envelope |
| module | [action, id] | Signed distribution operation result |
| module_updater | [action, argument or null] | Core updater result |
| selected | Versioned contract string such as "video-filter/1" | Number selected without loading libraries |
| managed | Boolean allowing controller maps | Active signed revisions, filter and pad |

`request` forwards the [client manager](../plugins/README.md) command set including preview, trust, refresh, remove-repo, install, update, uninstall, enable, disable, save-settings and choose. For example, send `["state"]`. Obtain user approval of the publisher fingerprint before trust. Call blocking updates off the UI thread.

Absent filter and pad are null. Signed filters carry the id and effective eight and ten bit lookup tables in `eight` and `ten`. Pad `destinations` maps each source face-button index to its destination. Native rendering, pacing, device-specific sessions and raw callback tables still use the [native client manager ABI](../client/include/plugin_manager.h).
