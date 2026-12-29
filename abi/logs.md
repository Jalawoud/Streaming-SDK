# Host log storage and incident collection

## Read-only severity parsing

Build the ABI with `--no-default-features --features host-log-values`
and open `logs` with `{}`. The only available method is `parse_log_level`.
It accepts a JSON threshold name or number such as `"warning"` or `3` and
returns an integer from 0 through 6. Invalid values return
`STREAMING_INVALID`. The parser neither retains a callback nor opens a
store. The profile accepts no owner, directory or database path. It cannot
export a logger or record, visit or collect diagnostics.

See [the isolated log parser test](tests/isolated_client/README.md#log-level-parser-through-the-c-abi)
for a direct and sandboxed comparison.

## Host management

Log storage requires the `host-managers` feature (included in `managers`).
Enabling this feature always selects the full domain, even with
`host-log-values` enabled too.
Only a trusted host should open these handles. The host selects the owner,
controls the store directory and can access records for every provider.
Give plugins a scoped logger.

Open with e.g. `{"database":"/absolute/path/host.db","owner":"camera"}`.
The store uses the SDK's corresponding `host.db.logs` directory. Pass an
absolute `directory` instead of `database` to select a dedicated store.
Use only an application-managed log directory. Opening it can create files,
recover a partial record and rotate old log segments. With `{}` no store is
opened. This supports standalone parsing and reading an existing collector.
An optional `owner` labels records submitted through the logger. Owner names
must be nonblank, single-line text without control characters, up to 512 UTF-8 bytes.

All arguments and responses are JSON. Use empty bytes for no arguments.
Void operations return `null`. Invalid inputs fail with INVALID. I/O errors,
failed delivery or process registration conflicts return FAILED. Unknown
methods return UNSUPPORTED.

## Sharing a store

Call `streaming_share_v1` with the service name `logs`. The resulting
[shared owner](include/streaming_shared.h) retains the same writer queue,
threshold, health and dropped count after the original endpoint closes.
A trusted thread can pass it to `streaming_open_shared_v1` for the `logs`
domain with `{}` and its own visitor peer. Omit both path fields. The new
handle retains the store independently and can be used only on its opening
thread. Release the shared owner once no more opens are needed.

An unbound store allows `{"owner":"camera"}` on a shared open. A store
already bound to an owner keeps that identity, including on later exports.
Changing it fails. The owner labels submissions, while reading and controls
still have host-wide access. Do not export this service to plugins.

To hand off only a logger, bind an owner and export `logger`. This selects
the store's logger if configured, otherwise the process factory at the time
of export. Open the service with `{}` and no peer. Only `record` is available.
A recipient cannot read records, configure a factory or change the owner.
A host adapter that already traces events under the same owner can export
`forwarded_logger` to avoid tracing them twice.

## Store operations

| Method | Input | Result |
| --- | --- | --- |
| `parse_log_level` | A threshold name or number, e.g. `"warning"` | Canonical level, e.g. `3` |
| `log_directory` | Database path as a JSON string | Associated log path, without opening it |
| `directory` | none | Configured store directory |
| `set_minimum_level` | `[revision,level]`, e.g. `[4,"warn"]` | Update ordinary diagnostics at an equal or newer revision |
| `status` | none | `{"is_writer":true,"healthy":true,"dropped":0}` for a healthy owner with no losses |
| `record` | [SDK diagnostic](diagnostics.md), e.g. `{"level":"Info","message":"Capture started"}` | Validate and submit with configured owner and current timestamp |
| `submit` | One stored log object | Submit a host-prepared record with its original timestamp |
| `flush` | none | Wait up to five seconds for the writer to flush queued records |
| `snapshot` | none | Array of stored logs, oldest first |
| `visit` | none | Visit oldest first and return the count |
| `visit_reverse` | none | Visit newest first and return the count, including the last delivered record |

Both `record` and `factory.record` accept a complete Diagnostic. For a
feature warning you can also supply exactly `warning`, `reason` and `outcome`.
The SDK fills in its default operation and action. To include an audit ID,
send a complete structured warning with the operation and action.

Stored records have `timestamp_ms`, `level` (lowercase string), `plugin` and
`message`, with optional `reason`, `outcome`, `audit_id`, `operation` and
`action`. Keep them log-safe. A bound owner must match `plugin` on submit.
For example, a stored message could be
`{"timestamp_ms":1700000000000,"level":"info","plugin":"camera","message":"Ready"}`.

Levels run from trace (0) to off (6). Filtering applies at submission and
at the writer. Operational warnings and failures carry their audit IDs and
remain eligible when ordinary messages are muted. A successful submission
can still be filtered or lost. Call `flush` before taking a snapshot or
changing policy when ordering matters. Check health and dropped counts.

To restore a saved level, open a trusted [state](state.md) handle on the
same database with the appropriate built-in ID. Read the host-owned record
with `json.get`. For a record containing `[revision, settings]`, pass the
revision and threshold field to `set_minimum_level`. The host chooses the
fallback for a missing or malformed setting.

Both visitor methods call the peer synchronously with method `logs.visit`
and one stored record per invocation. Forward callbacks return any response,
which the SDK ignores. Reverse callbacks return JSON `true` to continue or
`false` to stop. A callback error stops the scan and propagates its status.

## Process-wide host controls

Choose one logger factory at startup. The SDK retains this choice for the
life of the process. Registering a second factory fails.

- `factory.store` routes host-created plugin loggers to the current store.
  The process retains that store even after the endpoint closes.
- `factory.peer` routes events to the peer's `logs.record` callback as
  `{"owner":"camera","diagnostic":{"level":"Info","message":"Ready"}}`.
  The callback can run on other threads. Its successful response is ignored.
  Keep the endpoint open through plugin shutdown. Closing it releases the
  registration after outstanding calls return. Later deliveries fail.
- `factory.record` sends one SDK diagnostic via the host's configured
  factory using the bound owner. The default destination is stderr.

Call `diagnostics.start` to start the SDK's process-wide timing collector
and incident journal. Pass an absolute directory as a JSON string to run
without a store, or omit the argument to use the current store's directory.
It returns the initial snapshot. Choose either this collector or the raw
recorder in [diagnostics](diagnostics.md).
Both require the same SDK trace stream. The collector stays active after
the handle closes. `diagnostics.current` returns the latest snapshot or
`null` if no collector exists. Snapshots include the run ID, timing windows,
active operations, incidents, worker stages, history health and drop counts.

## Rust host binding

The [Rust logging module](bindings/rust/src/logs.rs) uses the same C service
with the default `json` feature. Cloning `LogStore` shares the same writer
across threads. Visitor closures can borrow the caller's state and always
run on the calling thread.

```rust
use streaming_sdk::logs::LogStore;

let logs = LogStore::for_database(database)?;
let logger = logs.logger("camera")?;
logger.info("Capture started")?;
logs.flush()?;
let mut newest = None;
logs.visit_reverse(|entry| {
    newest = Some(entry);
    Ok(false)
})?;
```
