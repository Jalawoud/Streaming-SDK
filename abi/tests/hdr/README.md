# HDR native resource qualification

Run from `abi/` on Linux with a prebuilt SDK containing `host-modules`.

```sh
tests/hdr/run.sh
STREAMING_ABI_LIB_DIR=/path/to/library/directory tests/hdr/run.sh c rust python
```

The [runner](run.sh) accepts the same groups and [toolchains](../portable/README.md)
as `tools/check-bindings.sh`. It compiles one [CPU fixture](../../src/hdr/fixture.c)
and creates a private runtime directory for its CUDA, NvCVImage and VFX symbols.
Use the runner for every test. The fixture supplies host-accessible storage for
GPU images. **Never dereference a real CUDA device address this way.**

Each process uses the public binding and the same prebuilt SDK shared library.
Each consumer writes the first output byte to stdout. The runner compares the
exact bytes to the single expected byte `0xcb` from input `0x34`. It checks
library and fixture hashes after each consumer. On glibc it also verifies the
loaded SDK, VFX runtime and driver paths in the dynamic loader trace.

| Consumers | Additional checks |
| --- | --- |
| C | Denial and retry, packed allocations, slot replacement, frame ownership through completion and view expiry |
| C++ | Rejected output callback, confirmed retirement and retry |
| Rust, Swift | Private images, callback-scoped output and release of the original context on close |
| Java, Kotlin | Direct buffers, unbinding and delayed completion through JNI |
| Python | Staging fallback after packed setup fails, preserved warning when diagnostic delivery fails |
| Go | Queued output signal and release of frame and context on the owning endpoint |
| C#, Objective-C | Managed owners and synchronous output from private images |

The [domain contract](../../hdr.md) describes native host responsibilities.
These tests cover the ABI and SDK control flow. They do not measure NVIDIA
image quality or hardware synchronization.
