# Application, library and launch targets

Open the `application` domain with `{}` and a trusted peer. Contract helpers
work without a peer. Pass UTF-8 JSON to each method, using `{}` for methods
without arguments. The distributor still verifies pairing, grants and the
selected application. This endpoint supplies neither process creation nor
filesystem or network access.

## Providers

For each row, the peer receives the callback shown. The peer returns the
SDK's JSON `Completion<Result<T, ()>>`. The caller receives the validated
completion. These examples show a successful launch and a failed status check.

```json
{"result":{"Ok":null},"decision":{"disposition":"Fulfilled"}}
```

```json
{
  "result":{"Err":null},
  "decision":{
    "disposition":{"Changed":"FailOperation"},
    "explanation":{
      "operation":"application.running",
      "warning":"Could not check the application",
      "reason":"The status query timed out",
      "outcome":"The host may retry",
      "action":"FailOperation",
      "audit_id":72
    }
  }
}
```

| Method | Input | Callback | `Ok` value |
| --- | --- | --- | --- |
| `launch` | `{"app_id":7}` | `application.launch` | `null` |
| `running` | `{}` | `application.running` | boolean |
| `poll_exit` | `{}` | `application.poll_exit` | `null` while running, then `"Success"` or `"Unsuccessful"` |
| `discover` | `{}` | `library.discover` | `LibrarySnapshot` |
| `artwork` | `{"id":"7","max_bytes":65536}` | `library.artwork` | `Artwork` or `null` |
| `artwork_with_provenance` | same | `library.artwork_with_provenance` | `{"artwork":…,"provenance":"Provider"}`, `"UserOverride"` for user choices, or `null` |

The launch callback receives the supplied application ID and a `cancelled`
boolean. Image callbacks receive the supplied ID and byte limit. Other
callbacks in the table receive JSON `null`. A provider can return a successful
degraded result using `Changed` with `Degrade` or `UseFallback` and a matching
explanation. Use the exact callback name in `operation`. A valid local failure
returns ABI success with `Err` and an explanation. An invalid completion or
failed provider callback returns ABI failure. Host policy decides whether to
retry or end a stream. With `{"diagnostics":true}`, the peer also receives
`application.diagnostic` with a warning object. Its reply is ignored. Dropped
diagnostics do not erase the completion's explanation.

After every launch attempt, including failures, call `cleanup` before another
launch. The SDK calls `application.cleanup` with `null` once, even if the
endpoint closes first. Return `null` on success or a log-safe warning such as
`{"reason":"The application did not exit","audit_id":72}`. Explicit cleanup
returns this warning or `null`. A second cleanup returns `null`. Between calls,
`cancel_attempt` marks this attempt cancelled and sends
`application.cancel_attempt` with `null` once. Return `null` to acknowledge.
Both `cancel_attempt` and `is_cancelled` return the local cancellation flag.
A degraded or fallback status cannot confirm an exit. The endpoint rejects
an unconfirmed `running: false` or a non-null `poll_exit` without a fulfilled
decision.

### Cancel a launch from another thread

Direct `launch` still works. To allow a supervisor to cancel startup, use
two thread-owned handles.

1. On the provider thread, call `prepare_launch` with `{"app_id":7}`. Keep
   the entire reply private. It is a single-use controller configuration.
2. On the supervisor thread, open a second `application` handle using that
   reply as the config and no peer. This controller can call only
   `cancel_attempt`, `cancel_session`, `stop` and `is_cancelled`, each with
   `{}`. The first three assert the SDK's attempt, session and stopping flags
   respectively. Each returns the combined cancellation state.
3. On the provider thread, call `launch` with the same app ID. During
   `application.launch`, query the scoped service `is_cancelled` with `{}`
   through `streaming_service_v1`. Poll between bounded steps. The controller
   changes flags without calling the peer from another thread. Cancellation is
   cooperative and cannot forcibly interrupt a blocked callback.
4. If already cancelled, startup fails before entering the provider. A late
   successful reply after cancellation cannot publish a running application.
   Always call `cleanup` on the owner. Only an entered provider receives
   `application.cleanup`. Retirement invalidates the ticket and controller.
   Close both handles on their respective owner threads.

A controller tracks one launch attempt. For a session that is stopping,
the host must also decline subsequent launches and signal other active
attempts. It retains responsibility for worker deadlines and session policy.

A snapshot can look like this.

```json
{"coverage":"Complete","source_location":null,"entries":[
  {"id":"7","name":"Mixer","kind":"Tool","last_played":null,"install_dir":null}
]}
```

Entries are `Game` or `Tool`. IDs are unique opaque strings. Timestamps use
Unix seconds. Paths are descriptive UTF-8 strings. Only `Complete` coverage
permits inferring removals. `Partial` and `Absent` require an explanation, and
`Absent` requires an empty list. An `Artwork` contains `mime` (`Png`, `Jpeg` or
`Webp`) and `bytes` (a JSON array of octets). The bridge checks size and format
signatures. The consumer still validates the image before rendering it.

## Linked targets

Register a local contract in the open configuration.

```json
{"contract":{"provider":"studio","feature":"review","client":"core.review","namespace":"review","version":2}}
```

* `identifier` accepts a JSON string and returns its validity.
* `valid` accepts a contract object directly and returns its validity.
* `prefix` returns the registered prefix, here `"review-v2"`.
* `resolve` calls the peer's side-effect-free `launch.resolve` probe with
  `null` and returns the current key. Failure, withdrawal or an invalid key
  yields `null`. Recheck availability before each launch.
* `matches` accepts an authenticated feature and the locally resolved key
  together, for example `{"provider":"studio","id":"review","client":"core.review","version":2,"capability":"mix","key":"mix"}`.
  It returns whether they match the registration.
* `path` accepts `{"key":"mix","resume":true}` and returns
  `"review-v2/mix/resume"`. An invalid key yields `null`. A path alone grants
  no authority.

## Windows verified application handoff

Only a trusted host may register these resources and drive these calls.
Use a fresh endpoint per verified application. The host verifies the user
profile, process identity, job membership and permissions before lending
handles. Register the following fixed, zero-length opaque slots for the
launched application and leave them unchanged until cleanup.

| Slot | Kind | Host obligation |
| --- | --- | --- |
| `application.process` | `win32.process` | Live, verified process handle with only the required rights |
| `application.job` | `win32.job` | Live, duplicable handle to the application's own job |

After a successful launch call `windows.handoff` with `{}` once. The
`application.windows.handoff` peer gets `{"app_id":7}` and the borrowed views
`process` and `job` of the corresponding kinds. Reply with JSON `null`.
If the peer fails to acknowledge, the endpoint refuses replay and limiting.

The host calls `windows.connected` with a JSON boolean on connection changes.
It and `windows.generation` (input `{}`) report the SDK activity generation
or `null` while disconnected. Reconnecting advances the generation.

A background observer can use the owner’s `windows_activity` [shared
service](include/streaming_shared.h) after a successful launch. Open an
`application` endpoint on each observer thread with that service, `{}` and
no peer. Only `windows.generation` and `is_cancelled` are available. Both
take `{}`. During a pause the generation is `null`, and a quick pause and
resume still advances it. After cancellation, cleanup or owner close,
`is_cancelled` stays true and the generation stays `null`, even if the same
owner launches another application. A reader holds no job or process handles.

While connected after handoff, pass a frame rate in millihertz (1–1000000)
to `windows.limit`. The SDK job limiter lends a temporary `job` view to
`application.windows.limit` and supplies `generation` and `millihertz` in
JSON. Reply with `null`. Neither peer may retain, duplicate or close views.

The host keeps ownership of desktop selection, worker creation, commands,
user tokens, pairing and interactive profile verification. No call accepts
a PID, process command, credential or raw handle in a payload.

### Windows startup through the trusted distributor

A distributor that owns process creation can instead register the immutable
[`streaming_application_launch` table](include/streaming_application.h)
as slot `application.launch`, kind `win32.launch`, with version 1 and exact
table size. Bind `application.job` as above. The authorized distributor must
hold the registration, policy bytes, callback code and context alive and
thread-safe until the last release. Supply a fresh grant per attempt.

The table's policy is at most 65536 bytes of JSON. It comes only from the
trusted registration. The endpoint does not take policy in a method payload.
The example below describes an interactive, per-client worker. Omit `pairing`
for a regular application.

```json
{
  "target":"studio",
  "shell_pid":1252,
  "pairing":{"id":"device-7","label":"Desk"},
  "stream":{
    "session_id":1,"generation":4,"resuming":false,"app_id":7,
    "width":640,"height":480,"fps":60,"bitrate_bps":1000000,
    "codec":"H264","bit_depth":"Eight","chroma":"Yuv420",
    "hdr_requested":false,"audio":true,"audio_duration_ms":5,
    "controller":true,"haptics_pcm":false
  },
  "placement":{"watch_ms":8000,"attempts":1,"retry_ms":0,"fit_fullscreen":false}
}
```

`target` is a local identifier. The host retains the exact executable,
arguments and authorization. The owner must verify the interactive shell PID
and profile. An unpaired registration may set `current_process` to true for
the host's verified non-elevated profile. Only that mode accepts `defaults`,
an array of environment variable names to consider as child-only defaults.
The SDK never reads their values. The native owner must reject disallowed
names or permissions and apply placement only to verified owned windows.

1. Call `prepare_launch` with the authorized app ID, then `windows.launch`
   with `{}` on the owner thread. A different ID, reused grant, arbitrary
   command or conflicting pairing and profile fails. A worker binding
   invokes `application.windows.client` with `id` and `label` (reply `null`),
   then `application.windows.session.application` with `stream` (reply with
   zero bytes). Treat the display label as untrusted. Preparation registers
   `application.windows.session.application.cleanup` with empty input and
   reply before the first callback so a failed setup still unwinds.
2. The native host's `create` callback receives the registered context,
   selected app ID, rendezvous and normalized options. The options contain
   `target`, `shell_pid`, `current_process`, `defaults` and `placement`.
   The rendezvous is empty for a regular application. A paired desktop uses
   a fresh 32-character hexadecimal string for the fixed standard-user
   worker. The host must check live grants, consume the grant exactly once
   even across endpoint restarts, verify identity and job membership, and
   handle cleanup if launch fails. It transfers one owned process HANDLE or
   returns NULL. Do not return a pseudo handle.
3. The application peer receives `application.windows.created` with
   `{"app_id":7}` and borrowed `process` and `job` views. Return a launch
   completion with `Ok` set to `null` on success. An explanation must name
   `application.windows.created`. The `create` callback and
   the created peer may query the scoped `is_cancelled` service. This route
   includes the handoff. Skip the separate `windows.handoff` call. The SDK
   retains the transferred process handle through cleanup. Closing a handle
   alone does not end the process. The host retains ownership of shutdown
   and any startup rollback through its job.
4. Use `windows.connected` and `windows.limit` as above. On a paired desktop
   with negotiated controller support, pass an authorized gamepad event to
   `windows.input` or a feedback batch to `windows.feedback` only while
   connected. The corresponding `application.windows.session.input` and
   `application.windows.session.feedback` callbacks use the [session](session.md)
   payload formats. They must preserve event kinds, controller slots and
   batch length. No method injects device input. The host verifies live
   input grants before dispatch. Replacing the launch or job registration
   invalidates the paired filters and the job limiter.
5. Poll through the usual `running` and `poll_exit` callbacks and always
   call `cleanup` on the owner, including after failure. The application peer
   and host retain responsibility for the authorized process lifecycle.
