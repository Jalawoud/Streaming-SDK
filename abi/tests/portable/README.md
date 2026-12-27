# One native plugin through ten SDK bindings

Run from `abi/` on Linux with a prebuilt `libstreaming_abi.so`. The default
library directory is `target/debug`. Keep the library unchanged during the run.

```sh
tests/portable/check.sh
STREAMING_ABI_LIB_DIR=/path/to/library/directory tests/portable/check.sh c rust python
```

With no arguments the script runs C, C++, Rust, Java, Kotlin, Python, Go,
C#, Swift and Objective-C. It accepts the same group names as
[`tools/check-bindings.sh`](../../tools/check-bindings.sh). Every run needs a C11
compiler and GNU coreutils.

| Group | Additional tools |
| --- | --- |
| `c` | None |
| `cpp` | C++17 compiler |
| `rust` | Cargo and rustc with Rust 2024 support |
| `jvm` | CMake, C++ compiler, JDK 11+ with JNI and Kotlin compiler. Set `JAVA_HOME` and `KOTLINC_EXECUTABLE` if needed. |
| `python` | Python 3.10+ |
| `go` | Go 1.21+ with cgo |
| `csharp` | .NET 8 SDK |
| `apple` | Swift 5.9+, Clang and GNUstep Base. Set `GNUSTEP_OBJC_INCLUDE` to the directory containing `objc/` and optionally set `OBJC` to select a compiler. |

The script compiles the [standalone C plugin](../../../host/portable/tests/session_plugin.c)
once in a private temporary directory. Each consumer opens a fresh
[`portable` endpoint](../../portable.md) in its own process, grants only
`example.session` v1 `phase` invocation and loads the trusted image through
a named native resource. It immediately unbinds that name, queries the
plugin, sends `VS_CONNECTED`, queries it again and closes it.

The harness compares each consumer's exact replies, including the initial
binary zero and the subsequent phase byte `3`. It verifies the hashes of
the plugin and C runtime after each consumer. The separate
[C callback test](../../src/portable/conformance.c) covers borrowed media,
scoped services, a linked factory and one-time table ownership transfer.
