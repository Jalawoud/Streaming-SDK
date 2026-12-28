# Core updates

The `updates` domain belongs to the trusted application. Only use release
pins embedded in the application build and an application-controlled package
directory. Never forward registration requests or paths from a peer, plugin,
downloaded manifest or UI setting. Registration changes trust for the whole
process and survives endpoint close. Register before loading providers and
link all consumers to the same SDK instance.

Open with `{}` to register channels and check the target. For private native
components, set `package_root` to the absolute application directory containing
the distribution's `components.json`, `bundled` and `active` directories.
The SDK reads the inventory at open. Reopen after a package change.

## Application modules

An optional `modules` array on open adds descriptors compiled into the
application. Every ID must be unique across this array and the package.
An example for an application-owned package follows.

```json
{"modules":[{"id":"app.bundle","contract":"bundle/1","bundled":"1.0.0",
             "target":"x86_64-unknown-linux-gnu","limit":1048576,"validate":"peer"}]}
```

Use `target` from the build for native modules and `any` only for portable
data. The limit is in bytes. Choose `library` for platform header validation,
`peer` for a package with its own validator, or `library_and_peer` to require
both. The last two require a trusted application callback at open.
No descriptor can supply a publisher key or repository.

The synchronous `updates.validate.<id>` callback receives raw payload bytes
after the SDK checks the signature, version, target, length, digest and any
required library format. Reply with JSON `true` to accept. Rejection,
malformed replies and callback failures prevent selection of that candidate.
Checks can occur more than once and also apply when reading installed data.
A metadata-only check does not load a payload.

For native members of a peer-validated package, the trusted
`updates.member.<id>` extractor receives the whole freshly validated package.
Return the requested library's raw bytes from that package or fail. The SDK
checks platform format and writes a digest-named member beside the package.
Never relay either callback to an untrusted plugin.

## First-party update grants

Obtain an updater share from a trusted provider such as the console's
`web` or `seat` service. Supply these shares when opening `updates` with
`{}`. You may pass multiple grants for the same application role, including
on a different thread. An application can combine these with local modules.
The endpoint rejects duplicate IDs across all sources and mixed host and
client grants. You cannot create a grant by naming a module in JSON.

Each grant fixes the module ID, contract, baseline version, target and byte
limit. The SDK checks eligibility when exporting and opening, and resolves
the compiled validator again for the requested action. For example, a managed
seat update needs the machine configuration and the staging validator.
Only a verified payload can reach that validator. A consumer peer cannot
replace it. Reopen without an unavailable grant to process unrelated modules.

Use `inventory`, `describe`, `configured`, `execute`, `command` or `run` with
the grant. The scheduler requires its matching `app`. Selected payloads, extracted members
and staging via `prepare` remain private to the owning provider.
Keep endpoint creation and registration under application control.

## Register the application

Choose one of these methods. Both take a JSON object with `channels` equal
to the application's embedded channels document (a JSON object with
`repository`, `keys` and `modules`).

* `register_client` takes the client storage `id` and optional absolute
  `private_data` root. The `client-managers` feature supplies this operation.
  It resolves the same validated profile as the client plugin manager and
  uses `module-channels.json` alongside its plugin directory.
* `register_channels` takes an absolute `path` for the private state location.
  The host chooses this location independently of the working directory.
  The SDK never reads keys from that path.

A response of `true` means registration succeeded. A response of `false`
means the operator supplied `STREAMING_MODULES`, which takes precedence.
Repeated registration, rejected pins and unusable storage return a failure.
The application can continue with its bundled providers after a failure.

## Inspect or update the package

Inputs and outputs use JSON unless marked as bytes.

| Method | Input | Output |
| --- | --- | --- |
| `target` | Empty | Build target triple |
| `sources_enabled` | Empty | Whether the operator or application configured sources |
| `library_format` | Raw library header bytes | Null for a recognized platform format. This check alone cannot authenticate code |
| `inventory` | Empty | Array of package descriptors with id, contract, target, bundled version and size limit |
| `describe` | JSON module ID string | Print tab-separated coordinates to stdout and return null |
| `configured` | JSON module ID string | Whether this contract and target have a source |
| `selected` | JSON module ID string | Verified version, path and size, or null for bundled |
| `selected_bytes` | JSON module ID string | Raw verified bytes, empty for bundled |
| `member` | JSON module ID string | Extracted library version, path and size, or null for bundled |
| `member_bytes` | JSON module ID string | Extracted library bytes, empty for bundled |
| `prepare` | JSON module ID string | Private components only. Null after staging a verified update or digest-checked bundled library. Run before provider loading |
| `execute` | Object with id and action (status, check, update or rollback) | Object with id, version and status. A selection applies at next launch |
| `command` | Same as `execute` | Print the outcome to stdout and return null |
| `run` | Object with app (host or client), action and optional argument | SDK schedule, channel and per-module report |

The scheduler accepts status, tick, check, update, rollback, policy and channel.
Supply a module ID for rollback, optionally an ID for check or update, a mode
(off, check or install) for policy, or a release name for channel. Check, update
and due ticks may block on pinned sources. Inspect each module's error even
when the scheduler returned successfully.

For the player's built-in contracts use `module` and `module_updater` on the
[client manager](managers.md). Application validators do not replace the
distribution's checks on private bootstrap components.
