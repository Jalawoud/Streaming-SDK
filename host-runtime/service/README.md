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
  replace `paired` with its leaf certificate SHA-256 in hexadecimal. Clients
  can open, disconnect, resume or quit the sign-in Desktop. New pairing,
  management and extension routes stay disabled. This flag grants no OS
  desktop access. Windows and Plasma support supervised handoff of an active
  stream. LightDM clients reconnect after login.
* With supervised Plasma Login handoff, devices with library, view and launch
  access also see saved applications and their covers. Selecting a game opens
  the login screen and keeps that selection through a pre-login disconnect
  and resume. Quit cancels it. No app, preparation or state command runs on
  the greeter. Keep the stream connected while signing in. After the first
  frame of the approved owner desktop, the host rechecks the device and saved
  entry and starts the app once through the Linux provider. Changes to the
  saved entry or loss of authorization cancel the launch. There is no
  persistent queue. An idle sign-in session cannot start an app on a later
  login. Remote controls, monitor profiles and presets stay off this list.

Run `bash tests/service.sh HOST STATE_BROKER` from host-runtime on Linux to
exercise service-enabled binaries in a private namespace. The test does not
access the machine's real login screen or change installed services.

On Linux the optional `linux/greeter.py` adapter has two roles. A LightDM
wrapper in the unprivileged X11 greeter offers a fixed SDR frame stream.
The enrolled host's user service monitors that publisher and the user
desktop publisher. Both peers check the kernel's local socket credentials.
The wrapper checks the active seat and greeter class with logind, exits on
greeter loss and never forwards X11 authorization files. The product must
supply the two distinct UIDs, `paired` or a certificate fingerprint and
host command. See the Amaterasu packaging for an example.

The adapter supports only the X11 greeter on seat0 and the published
Plasma Wayland desktop. The test in `tests/greeter.py` simulates the
supervisor roles. It does not exercise LightDM, login input or a real client.
