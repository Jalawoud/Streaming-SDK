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
* A supervisor passes `--supervised` after the database path and holds the write end
  of a private stdin pipe. Closing it requests shutdown. Substituting
  `--discovery-only` restricts the process to discovery only.
  The Windows ServiceBase adapter and the interactive owner coordinate their
  children in a protected machine profile. Use one signed-in account task.
* A display manager that has authorized a capture and input session can
  run `serve DATABASE --greeter-client paired` there. Normal device trust,
  revocation and Desktop permissions apply. To restrict access to one device,
  replace `paired` with its leaf certificate SHA-256 in hexadecimal. Only
  discovery, Desktop listing, launch and cancellation are available. New
  pairing, management and extension routes stay disabled. The flag grants
  no OS desktop access. Windows and Plasma support supervised handoff of
  an active stream. LightDM clients reconnect after login.

Run `bash tests/service.sh HOST STATE_BROKER` from host-runtime on Linux to
exercise service-enabled binaries in a private namespace. The test does not
access the machine's real login screen or change installed services.

On Linux the optional `linux/greeter.py` adapter verifies the active
seat0 greeter. Plasma Login Manager uses a KWin output on a leased
Virtual Screen. The adapter performs display operations in the greeter
account and never forwards its Wayland socket or D-Bus address. The
supervisor watches for the owner's published desktop generation. The
LightDM wrapper instead offers a fixed SDR X11 frame stream and exits
on greeter loss without forwarding X11 authorization files.

Both peers check local socket credentials. The product supplies distinct
non-root UIDs, `paired` or a certificate fingerprint, and a host command.
See the Amaterasu packaging for an example. The tests in `tests/greeter.py`
simulate supervisor roles without exercising OS authentication.
