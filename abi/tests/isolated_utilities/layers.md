# Layer and delayed service qualification

From the SDK root, use an ordinary Linux or Windows account. The test needs the locked Cargo dependencies available offline, a working platform sandbox and Python with assertions enabled. Use a writable, dedicated target directory. The signed case also needs OpenSSL.

```sh
python -B abi/tests/isolated_utilities/run.py --target-dir target/utility-check --case layers --case deferred --case broker --case packages --case signed
```

The launcher builds one worker with the embedded SDK and one host-side ABI library. It prints their SHA-256 digests and checks that the worker bytes stay unchanged across roles. No real device, desktop, network or user content enters these tests.

## What to verify

The v3 Rust exchange also uses two separate processes. Its caller must receive the exact downstream bytes and audit ID 77 after a transparent relay. The owner validates each frame between them.

* **Layer transport v3.** The `layers` case runs the same worker directly and in a User sandbox. Four adapters exercise direct return, exact relay and a replacement on both sides of a continuation. They forward only 7 and 10 and return 100, 8 and 22. The raw case preserves a NUL and non-ASCII text. The typed callback rejects a second forward. Each ABI role checks initialization, cleanup in reverse registration order and expiration of callback services before successful process exit.
* **Layer transport v4.** The `deferred` case uses a scoped worker. The only SDK Admin grant is the synthetic `example.score/1/inc` operation. The host adds one to a number. The process keeps platform isolation and receives no administrative OS privilege. An ordinary caller receives only `example.scale/1/apply`. Its identity, scope and revision must match on every approval and dispatch. The owner verifies that raw I/O and exchanges without the caller grant are refused.
* **Delayed effects.** Inputs 20 and 30 exercise the JSON and raw interface operations. Raw JSON retains its exact spaces. The extra submission 21 is busy because the same parent already scheduled that effect. The host withdraws approval for 40 on recheck and denies 50 at submission. Input 60 uses a typed SDK call through the public state broker. A worker-local framed loopback forwards the active call ID and the host receipt on the worker's real private connection. The host must receive exactly 20, 30 and 60 once. Executing during a live call is busy. Replaying any of the four consumed receipts is denied.
* **Management calls.** The `broker` and `packages` endpoints construct a built-in caller for each request. This caller has no private worker queue. Even inside an application operation, the JSON and raw `defer` and `run_deferred` variants must return `Denied`. The tests check that no extra input reaches the provider. Use the scoped worker interface for delayed effects.
* **Cancellation.** The signed provider reads `cancelled` during initialization. The bare alias must disappear during invocation, while `worker.cancelled` remains available. Only the application operation receives `operation.cancelled`. The [owner fixture](owner_context.py) checks false at open and during delivery, then true at close. Both manager routes deliver 519 from the signed provider for input 518. An out-of-scope cancellation query or a query with an unexpected payload fails.

To run just the signed provider and consumer checks, pass `--case signed --signed-role services` in place of the case list above.

For signed operation layers on Linux, also run `cargo test --manifest-path host-plugins/Cargo.toml --locked --offline --test owner_interfaces`. That fixture covers eight downstream outcome cases and the behavior of an unavailable required layer.
