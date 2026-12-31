# Optional host service

The ordinary host and client need no supervisor. Consumers can enable the
`host-service` feature on `streaming-host-runtime` to use the extra lifecycle
and sign-in options. Service registration belongs to the distributor.

* `serve --portable ABSOLUTE_DIRECTORY` opens a standalone profile. On Linux
  this directory must be owned by the caller with mode 0700. Separate 0600
  databases hold ordinary and sensitive records. Processes running as the
  same user can read this profile. Installed profiles never fall back to it.
  Windows continues to use the system's administrator-only protected store.
* Linux `--desktop-source x11` and `--desktop-source pipewire:SERIAL` select
  an already authorized session source, ahead of `--init-port`. This requires
  GStreamer, GBM and a render node. The operator supplies a PipeWire object
  serial for a shared video node. Never pass an arbitrary device or URL.
  Capture is SDR and input retains the normal uinput requirements.
* A supervisor sets `STREAMING_HOST_SUPERVISED=1` and holds the write end
  of a private stdin pipe. Closing it requests shutdown. Adding
  `STREAMING_HOST_BACKGROUND=1` restricts the process to discovery only.
  The Windows ServiceBase adapter and the interactive owner coordinate their
  children in a protected machine profile. Use one signed-in account task.
* A display manager that has authorized a capture and input session can
  run `serve DATABASE --greeter-client CLIENT_CERT_SHA256` there. Supply the
  SHA-256 of a paired client's DER leaf certificate in hexadecimal. Only
  discovery and that client's desktop list, launch and cancellation are
  allowed. No new pairing, management console or extension routes are
  available. Stop the process before retiring the greeter, then restart the
  ordinary host against the same state. The client reconnects. The flag
  grants no OS desktop access and cannot make Windows Session 0 interactive.

Run `bash tests/service.sh HOST STATE_BROKER` from host-runtime on Linux to
exercise service-enabled binaries in a private namespace. The test does not
access the machine's real login screen or change installed services.
