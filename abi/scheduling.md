# Host scheduling

The optional `host-modules` build exposes the scheduler already used by
the streaming host. Only trusted host startup code may own this endpoint.
Never forward methods from remote requests, a worker or a plugin. The only
operation without a policy peer is `available`, which reports a boolean.

Every method takes an empty span. The host must answer
`scheduling.authorize` with JSON true for the exact operation name sent
as UTF-8. Denials and malformed replies stop dispatch. The host chooses the
operation directly. Do not expose an unrestricted policy callback.

* `raise` applies the SDK's policy only to the calling thread, returning
  whether the request succeeded.
* `device` invokes the fixed host callback `scheduling.create_device` with
  no arguments and forwards its bytes or error. Register a trusted factory
  owner in slot `device` with kind `scheduling.device`. This callback can
  run on another thread. It must never run plugin code.
* Startup calls additionally need a native lifetime pin named `startup`
  identifying the role. Only one startup operation is permitted per handle.
  A host pin has kind `scheduling.host`. The host may call `adopt` only at
  process entry before creating threads. A failure requires stopping startup.
  A false result means normal priority is available.
* Only the installed Linux launcher may use kind `scheduling.launcher` for
  `handoff`. It must already have selected its trusted host image. Keep the
  launcher's existing process protections. The endpoint accepts no path or
  command, starts no process and grants no new OS permissions.

Pins are opaque tokens owned by the trusted application. The SDK keeps
them alive during use and never dereferences the registered address.
