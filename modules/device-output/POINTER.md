# Pointer and VHF releases

The host keeps permission checks, device selection, cancellation, controller
claims, contact sequencing, the pinned monitor, and input acknowledgements.
The SDK supplies a bundled implementation for each replaceable component.
Only pin trusted native publishers. Modules run in the host process.

| Release | Contract | Target | Replaced behavior |
| --- | --- | --- | --- |
| `host.input.pointer` | `pointer-output/1` | Linux, Windows | Normalized mouse, touch and pen conversion to bounded uinput events or Win32 pointer records |
| `host.input.controller` | `vhf-port/1` | Windows | VHF interface discovery, device I/O, feedback exchange and handle closure |

Build the native release from the SDK's `modules` directory with
`cargo build --release -p streaming-host-device-output --example pointer_output`
or, on Windows, `--example vhf_port`. Sign the corresponding shared library
from `target/release/examples` with [publish.py](../publish.py), the module
ID and contract above, the target reported by `modules list`, and a higher
stable version. Configure the host's operator-owned `STREAMING_MODULES`
file as described in the [module guide](../README.md).
Run `streaming-host modules update host.input.pointer` to select a release or
`streaming-host modules rollback host.input.pointer` to restore the prior selection.
Substitute `host.input.controller` for a Windows driver port update.

A pointer helper pins its converter at first permitted delivery. Device
retirement releases the selection. Each VHF port holds its implementation
until its file closes, including during retained player-one sessions.
Verification and loading failures use the bundled implementation and log
a warning. The host never retries an already submitted input on another
device. A VHF provider update does not install or replace a kernel driver.

The [pointer header](pointer_output.h) describes the synchronous C entry
point. The [VHF example](examples/vhf_port.rs) exports the three v1 C
functions. Open takes a zero-based interface index, returns a nonzero handle
through the output slot, and uses zero with a null handle for end of list.
A positive Win32 error stops enumeration, a negative one skips a candidate.
Exchange accepts the existing VHF v2 requests, returns zero and a byte count
on success, or a positive Win32 status. Close consumes exactly one handle.
