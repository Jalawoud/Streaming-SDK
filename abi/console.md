# Web console and managed seats

With `host-console` or `host-modules`, open `console` using `{}` in the trusted host.
`inventory` returns the built-in `host.management.console` and `host.session.seats` descriptors
with `id`, `contract`, `target`, `bundled` and `limit` in bytes. The
`web.validate` and `seat.validate` methods take raw package bytes and return
JSON null on a format pass. These checks grant no trust and write no files.

## One web release per listener

Call `web.selected` with empty input at listener startup. On true, send an
exact JSON name such as `"assets/main.js"` to `web.get`. It returns raw
bytes. Return HTTP 404 for an empty reply. Mixing assets from different
builds can break the management UI.

On false, use the entire bundled tree. On failure, log the diagnostic and
use the entire bundled tree. `web.get` fails without a selected update.
The first lookup pins the result, including absence or failure, until close.
Restart the listener to pick up a new selection. The host owns TLS,
authentication, API routing and content types. Only trust a distribution
publisher suitable for the management origin. See the
[web console contract](../modules/web-console/README.md).

For a listener serving on several threads, export the `assets` service
after `web.selected` returns true. Pass that one grant to
`streaming_open_shared_v1` on each worker with domain `console`,
configuration `{"assets":true}` and no peer. The worker may call only
`web.get` and `web.selected`. It cannot re-export services or run updates.
Each worker sees the same immutable release after the source closes or
the updater rolls back. Missing assets still return empty bytes. Without
a selected release the export fails. The separate `web` grant below
authorizes updates and must stay with the host scheduler.

## Managed helper lifetime

Call `seat.selected` with empty input once per host process. A selected
release returns `{"directory":…,"pacing":…}`. Keep this endpoint open for
the process lifetime to retain the SDK's file guards. Use a separate
endpoint for a web listener with a shorter lifetime. On null, use all
bundled helpers. On failure, log the diagnostic and use all bundled helpers.
Both results remain fixed on this endpoint through subsequent updates.

`seat.pacing.bundled` takes empty input and returns the default policy.
`seat.pacing.decode` accepts six raw bytes. Both return `overload_samples`,
`contention_samples`, `recovery_samples`, `overload_floor`, `contention_floor`
and `recovery_multiplier`. The host retains seat and budget policy.

In the helper process, `seat.worker_for_helper` takes empty input and returns
the worker path as a JSON string. It uses the current executable location.
No method accepts a worker path, starts a process or modifies an account.

## Trusted updates

Use an administrator-controlled installation and the exact machine
`STREAMING_MODULES` path required by the
[managed seat contract](../modules/seat-helpers/README.md).
`seat.updater_module` checks this requirement and returns the action's
descriptor. It accepts a JSON string naming `status`, `check`, `update`,
`rollback`, `tick`, `policy` or `channel`. Inspection performs no update.

For an individual seat action, pass `"status"`, `"check"`, `"update"` or
`"rollback"` to `seat.execute`. It returns `id`, `version` and `status`.
`seat.command` prints the SDK outcome and returns null. A check or update
can contact the pinned feed. Updates affect the next host startup.

Both methods invoke the trusted peer's `console.authorize` callback with
`method`, `action` and the full `module` descriptor. Reply with JSON true
only for an approved local operator action. Missing, failed, malformed or
negative replies deny the request.

To include these modules in the [host updater](updates.md), export the
`web` or `seat` share and open `updates` with the grants and `{}`.
Each export calls the same peer with `method` set to `@share.web` or
`@share.seat` and `action` set to `grant_updater`. Approval delegates all
updater operations on that module for the grant's lifetime. It survives
closing the source and requires no further callback. Keep it with the
trusted host scheduler. Each seat operation rechecks machine eligibility
and selects its SDK validator. Only verified releases may reach staging.
Omit an ineligible seat grant so other host modules can still update.
