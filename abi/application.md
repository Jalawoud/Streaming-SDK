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
Cancellation cannot interrupt an in-flight synchronous callback. Keep callbacks
bounded and run them on the supervised owner thread.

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

These methods expose the portable provider operations. Trusted Windows
desktop process handoffs and per-user worker handles remain platform-specific.
