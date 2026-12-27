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

## Register the application

Choose one of these methods. Both take a JSON object with `channels` equal
to the application's embedded channels document (a JSON object with
`repository`, `keys` and `modules`).

* `register_client` takes the client storage `id` and optional absolute
  `private_data` root. The `managers` feature supplies this operation.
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
| `configured` | JSON module ID string | Whether this contract and target have a source |
| `selected` | JSON module ID string | Verified version, path and size, or null for bundled |
| `selected_bytes` | JSON module ID string | Raw verified bytes, empty for bundled |
| `prepare` | JSON module ID string | Null after staging a verified update or digest-checked bundled library. Run before provider loading |
| `execute` | Object with id and action (status, check, update or rollback) | Object with id, version and status. A selection applies at next launch |
| `run` | Object with app (host or client), action and optional argument | SDK schedule, channel and per-module report |

The scheduler accepts status, tick, check, update, rollback, policy and channel.
Supply a module ID for rollback, optionally an ID for check or update, a mode
(off, check or install) for policy, or a release name for channel. Check, update
and due ticks may block on pinned sources. Inspect each module's error even
when the scheduler returned successfully.

This endpoint accepts private native components from the package inventory.
For the player's built-in contracts use `module` and `module_updater` on the
[client manager](managers.md). Application-specific Rust validators and
extraction of custom package members remain with the owning provider.
