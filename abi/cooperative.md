# Cooperative plugin APIs

An application or plugin can open one `cooperative` endpoint per operation in a host-api or client-api build. The owner chooses the request schema, key semantics, approval rules and how to use the result. This endpoint is synchronous. Keep it off real-time threads. The trusted peer supplies the routing and checks live permission before each callback. Opening the endpoint grants no permissions.

For example, a subtitle plugin could publish a line editor and open its own handle with this configuration.

```json
{"participants":[{"name":"cleanup","priority":2},{"name":"speaker","key":"track-2"}]}
```

Call `transform` with `{"key":"track-2","value":"Hello"}`. The SDK invokes `cooperative.call.cleanup` with that request. Return empty bytes to abstain or a JSON candidate such as `"Hello!"`. The owner receives `cooperative.accept.cleanup` with `{"key":"track-2","value":"Hello","candidate":"Hello!"}`. Return the single byte 1 to accept. Only then does `speaker` see the edit. Keep approval with the owner, including when a separate worker produces the candidate.

Each handle accepts up to 64 unique ASCII names using letters, numbers, dots, underscores and hyphens. Names and nonempty keys have a 128-byte limit. Omitted registration keys match all calls. Higher priority goes first, followed by ascending name. Invalid JSON, failed calls, replies over 64 KiB and unapproved edits are skipped.

| Method | Owner receives |
| --- | --- |
| `collect` | An ordered array of `{"name":…,"value":…}` contributions on the original input. Use this for suggestions and decoration data. |
| `first` | An empty array or a one-element array containing the first approved reply. Use a separate point for defaults or an authorized fallback. |
| `transform` | The last accepted value, starting with the owner's input. |
| `constrain` | Supply `{"key":"rate","value":{"min":10,"max":50,"preferred":40}}`. Participants return ranges in the inner format. The result contains min, max and value. The first accepted preference wins within the compatible intersection. Values are signed 64-bit integers. |
| `revoke` | Supply the participant name as a JSON string. Returns null. Later calls skip this participant. |

For synchronous before, after and around middleware in a host build use [ordered hooks](hooks.md). For isolation use [granted interfaces](interfaces.md). Callback names are local to the trusted peer and carry no worker identity.
