# Client negotiation

Use the `negotiation` domain with the `managers` feature. The viewer owns one
endpoint per launch attempt. This endpoint computes requests and transport
bindings locally. The trusted caller owns peer authentication, pairing,
route scope, capability checks, transport, host selection and cancellation.

## Select a protocol

- For installed providers open with `{"manager":{"id":"org.example.viewer","version":"1.0.0"}}`.
  Optional `private_data` and `bundled_plugins` are absolute paths inside
  `manager`. This runs the SDK's provider selection and claim resolution once.
- For a viewer's own embedded protocol use `{"declaration":{"extensions":{"refresh_millihz":true}}}`.
  Optional sibling `settings` is an SDK settings schema. The SDK validates
  the declaration and applies its defaults. Supply only trusted,
  application-bundled definitions. Never let a plugin or remote response
  choose the declaration, profile, header policy or trusted directories.
- `{}` uses the empty default protocol. An example `mode_rate` call with
  input `60` returns the JSON string `"60"`.

Use manager selection whenever installed plugins govern the session.
Changing the configuration requires a new endpoint. No peer callback is
required. The following operations use JSON for requests and results.
Pass an empty span for no-argument methods. JSON `null` is also accepted. XML means a JSON string containing
one XML document rooted at the relevant element, such as the selected
application row. Feed verified peer data to these methods.

## Session

| Method | Input | Result |
| --- | --- | --- |
| bind | SDK Invocation object | null on successful validation |
| invocation | null | Last successfully bound input, initially {} |
| check_prepare | null | Whether a hook must check the preparation result |
| mode_rate | Positive integer FPS | Negotiated mode rate as text |
| list_query | XML | Additional app-list query string |
| start_query | [XML, resume] | Extension fields only |
| cancel_query | [XML, app number] | Conditional quit query or null |
| announce | null | Array of validated [key, value] pairs |
| server_fields, details | XML | Approved server or application metadata object, or null |
| public_values | [XML, key] | Approved values or null |
| run_selection | [XML, host ID, app number] | Run selection stamp or null |
| verify_selection | [resume, from library] | null after checking the bound selection |
| select_run | [XML, host ID, app number] | null after binding a current run |
| app_identity | XML | Declared application identity or null |
| select_app | XML | null after selecting the SDK-extracted identity from that row |
| check_current_run | XML | null when the SDK's current-run check passes |
| checked_start | [XML, resume] | Final extension query with selected app and run guards |
| completed | [XML, resume] | Validated launch reply projection or null |

Bind an invocation before selecting the app and run. Duplicate lifecycle
fields are invalid. A rejected bind leaves the last valid invocation intact. Optional invocation keys
include `values`, `run`, `refresh_millihz`, `announce` and the paired
`prepare` and `release` calls. These are scoped to this attempt. Use
`checked_start` to build the guarded launch. Stop that attempt on a failed
guard. Start a new endpoint before changing peer, app or invocation.

## Routes

`routes` returns [operation, scope] pairs. `request` takes [scope, call],
for example `["paired",{"operation":"preset","write":true,"path":{"id":"dpad"},"body":"7b7d"}]`.
The SDK checks the chosen scope, operation, write effect, path parameters,
query, headers, lengths and constraints against the selected protocol.
`prepare` and `release` resolve the corresponding bound lifecycle call,
returning null when absent. A resolved request includes operation, relative
path, method, encoded query, headers, byte-array body, stream, http_port_offset,
requires, timeout_secs, response_headers, conditional, length and max_reply.
Check the required advertisement and approved peer before sending anything.
Keep invocation, route data and reply contents out of diagnostic logs.

## Transport

`transport` returns sample and unit needs, H.264 level, polling interval in
microseconds, and the SDK's worker and transport requirements. `share` takes
a hook ID string and returns its owners bitmask, review flag and plan summary.

`negotiate` takes an SDP string in `sdp`. Optional fields are `reserved`
(native message IDs), `pyro` (boolean), `server_xml` (only approved fields
are projected) and `hook` (use that hook's plan). The result contains
`flags`, `fields` and `messages` with key, ID, direction, reliability,
sequencing, group and recheck metadata. Pass [key, length] to
`message.accepts` and [key, owners] to `message.belongs`. Only the last
successful answer applies. Beginning a new offer invalidates the previous
answer even on malformed input. A successful bind also clears the answer.
Enforce direction and recheck requirements separately before dispatch.

Malformed inputs, undeclared operations, stale selections and guard failures
return INVALID. Manager selection failures return FAILED. Unknown methods
return UNSUPPORTED. Optional results use JSON null. Missing or conflicting
offer attributes can legitimately leave channels unselected.
