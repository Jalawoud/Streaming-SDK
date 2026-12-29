# Auditing sandbox support

Plugin authors can start with [migration and approval](migrate.md).
Use this audit to look up an operation, follow its selection and grant checks, and compare evidence across deployments.

## Rebuild the table

Run on Linux with Python 3.11+, Clang and the development headers listed in the [native inventory](../../abi/native-inventory.md). Set `CLANG` to choose the compiler. Start at the SDK root.

```sh
python3 -B scripts/check-sandbox-tests.py
python3 -B scripts/check-sandbox.py --check
python3 -B scripts/check-sandbox.py --tsuki ../Tsuki --amaterasu ../Amaterasu \
  --out-dir reports
```

The SDK check needs neither application. Supply either or both application roots to include those declarations and validate their implementation paths. From a single consumer checkout use `python3 -B sdk/scripts/check-sandbox.py --tsuki .` or `python3 -B sdk/scripts/check-sandbox.py --amaterasu .`.

Open `reports/sandbox-explorer.html` locally to search by name, grant, source, handler or observed effect. Choose one environment for the measured fraction. Expand a row to inspect its path and the underlying test. Export the selection as TSV or use `sandbox-matrix.tsv` and `sandbox-summary.md` directly. Counts include related declarations, binding entry points, wire operations, configuration selectors and public values. They measure inventory coverage. Several rows can describe aspects of one feature.

For a fresh comparison with the compiled Rust SDK follow [Auditing the public API](../../abi/inventory.md). The [ABI workflow](../../.github/workflows/abi.yml) checks the ledger independently and with a fresh inventory. Without `--inventory` the checker uses the committed public mappings. Pass the option again for each additional target inventory.

## Value-only build profiles

The default ABI omits the player and the standalone client model. A shared method still requires its endpoint to be present. The viewer endpoint advertises `runtime.version` for compatibility, but the version query requires `client` or `client-values`.

Build with `--no-default-features --features client-values` for local mode, presentation, version and session decisions. Open with an empty object for the first three. A session decision needs a caller-supplied snapshot of state, app number and paired-session control. It cannot probe, pair or launch. The [client role table](../../abi/contracts/roles/client.tsv) keeps player operations separate. When both features are selected, the full player uses its most recent probe or library response.

Build with `--no-default-features --features host-log-values` to parse log levels locally. The [log role table](../../abi/contracts/roles/logs.tsv) reserves writers, shared loggers and stores for `host-managers`. The default ABI includes that manager, so adding a value feature to a default build does not remove existing manager operations.

## Interpret a row

The stable identifier combines a family and an exact name. The declaration identifies the source, the reviewed path names the reusable trace and the linked stages identify selection, approval, transport and handling. The result describes the expected effect. The evidence columns state which part was observed.

| Audience | What is being assessed |
|---|---|
| plugin | Independently installable callbacks and their brokered effects, including providers selected by the host |
| worker | Worker-facing services, lifecycle, wire operations, layering and peer negotiation |
| stock | Pinned bundled roles or private commands of the distributor |
| application | Management, process creation, operator approval and resources retained by the application |
| library | Local computation or public metadata in the caller's own build |
| data | A declarative contract interpreted by the receiving application |

Read Linux and Windows independently. A trusted reference can run in the application or as an unrestricted test process. Stock means a bundled worker. Third party means the independently packaged or separately built test participant. A test may exercise a local SDK implementation compiled into that worker. This gives it no implicit access to the application's runtime, device handles or credentials. A brokered effect records what crossed the boundary and what remained with its owner. The other-platform column records platform-specific qualifications. An OS-specific Rust declaration or a parsed Windows header alone provides no runtime evidence.

The status vector in [traces.tsv](traces.tsv) gives six source dispositions, in the order Linux trusted, stock and third party, then Windows trusted, stock and third party.

| Code | Status | Meaning |
|---|---|---|
| U | untested | No qualifying observation for this exact cell |
| P | partial | The path covers a subset, or a run establishes only part of the effect |
| M | missing | No implementation of the requested behavior on this path |
| R | intentionally restricted | The role, platform, resource or operation is deliberately unavailable |
| — | verified | A separately recorded run established the stated effect for this operation and environment |

A synthetic sample verifies only the checked stimulus and response. A simulated controller does not demonstrate a physical battery reading. Loopback only covers the tested endpoints. A hardware result is tied to the tested device and processing path. A restricted or missing path requires a new implementation review. Evidence alone cannot override it or promote a reviewed partial implementation to verified.

With a recorded test ledger, the summary links partial counts to filtered views. **With observation** includes a measured alternative or a denial. **Source only** means no matching test result is attached for that operation in the selected environment. Read the recorded effect to distinguish a delivered capability from a preflight rejection.

## Attach a qualification run

The source-only command intentionally emits no verified cells. Keep `reports` and `evidence` beside each other when using a qualification bundle so links from the explorer remain portable. The observation file, method report and copied logs are external inputs. Run against the same SDK and application sources as the qualification.

```sh
python3 -B scripts/check-sandbox.py --tsuki ../Tsuki --amaterasu ../Amaterasu \
  --inventory sdk-inventory.json --observations evidence/observations.tsv \
  --linux-methods evidence/abi-methods.tsv --windows-methods evidence/windows-methods.tsv \
  --out-dir reports
```

The optional Linux method table comes from `STREAMING_METHOD_REPORT` in `abi/tests/peers/check.sh`. It tracks the success and error counts of the common ABI controls. Call totals, successful loads, callback acknowledgements and default values do not qualify an isolated effect. Set `STREAMING_PEER_DETAILS_DIR` to retain the assertion source, line and comparison class per binding, with request and reply content omitted. Compare the binding outputs before relying on the controls.

Use the separate Windows table from the native Windows run. The headless binding driver writes a row even when it omits a method, with zero successes and zero errors. The report labels that case as omitted. Neither a Windows omission nor a result on another platform establishes a passing call. Both method tables are optional.

An observation file is a UTF-8 tab-separated table. Use one line per measured operation and cell, with these columns in order.

```text
operation	cell	outcome	evidence	test	marker	sha256	log	effect
```

- Copy the exact operation identifier and a cell such as `windows_third_party` from the source report. Choose verified or partial for a measured behavior. For a confirmed refusal of an already restricted operation use intentionally restricted. The refusal adds evidence without changing its status or counting as a verified behavior.
- Use one evidence kind from `isolated worker`, `native fixture`, `hardware`, `packaged application`, `live session`, `simulated fixture` or `unit test`. Independent and bundled workers require their own positive effect checks. Distinguish simulated inputs, synthetic sources and hardware.
- Identify the actual assertion with a repository-relative `file#source token`. Prefix consumer paths with `Tsuki/` or `Amaterasu/`. Describe the stimulus, result, denial controls and material limitations in the effect field.
- Use a log path relative to the observation table, a literal result marker and the lowercase SHA-256 of the retained log bytes. Keep identifiers, customer data and credentials out of logs. When extracting records, retain source line numbers and original and excerpt hashes separately for reconciliation.
- The checker validates the row, source anchor, evidence class, marker, digest and path containment. It rejects duplicate results, invalid combinations and missing artifacts. A human reviewer still needs to confirm that the assertion demonstrates the particular effect, platform and deployment being claimed.

## Review an SDK change

1. Rerun the [catalog and inventory checks](../../abi/inventory.md). The scanner reads the registered ABI tables and dispatch sites, native declarations on both targets, optional tails, versioned wire families, hooks, permissions, manifests and selected application integration surfaces. Its source patterns are explicit. Extend them and add a mutation test when introducing a new declaration style, header family, IPC scheme or independently loaded component.
2. Add any new path stages to [anchors.tsv](anchors.tsv). Identify live code with a compact, distinctive token sequence. C, C++ and Rust markers tolerate line wrapping and ignore comment and string decoys. Quote the complete literal when selecting a string operation.
3. Review the path with the component owner. Specify exact permissions, version and lifetime, each direction, expected effect and platform limits in [traces.tsv](traces.tsv). Give management APIs their own application row. Assign the exact new names in [routes.tsv](routes.tsv). Group names only where the whole trace applies. A new name has no implicit disposition.
4. Run the checker and the focused positive, denial, revocation and teardown tests. Record the new outcomes separately. Do not infer independent support from a pinned stock worker, a matching ABI name, an unexercised Rust alias or another OS.
