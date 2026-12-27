# Stage an application SDK

Run this command from the SDK checkout with Python 3.11 or newer. Supply a
**trusted** shared library built from this checkout and a new output directory.
The command loads native code in the Python process. It needs no compiler,
network access or installed Python packages.

```sh
python3 -B abi/tools/package_sdk.py \
    --library abi/target/release/libstreaming_abi.so \
    --output ./streaming-sdk
```

Run on the target OS with a Python process that can load the library and
its dependencies. Use `libstreaming_abi.so` on Linux, `libstreaming_abi.dylib`
on macOS or `streaming_abi.dll` on Windows. For Windows linkers add
`--import-library PATH` from the same build. With MSVC use Cargo's
`streaming_abi.dll.lib`. The adjacent `streaming_abi.lib` is a static archive.
The tool checks the import names and DLL name in the supplied archive. It
copies the import library into the new package as `streaming_abi.lib` for
MSVC or `libstreaming_abi.dll.a` for MinGW. Check target compatibility by
building and running your application. Staging requires a native library
and cannot load an Android build on a Linux workstation.

The tool checks ABI v1, the C exports, generated operation names and each
linked domain's exact contract bytes. Feature subsets are supported.
`manifest.json` lists the verified domains, library path and SHA-256 digest
plus the optional import library path and digest.
All bindings include the full vocabulary. Query `bridge.domains` at runtime
and check provider, permission and device requirements for each call.

To compile and run consumers from the package, run
`python3 -B abi/tools/check_package.py ./streaming-sdk` in the source checkout.
The check needs Cargo, CMake and a C++ compiler. It also runs Swift and
Objective-C on macOS. For an all-feature Linux package, add `--full-linux`
to run all ten language suites with the [binding toolchains](README.md#run-conformance-checks-on-linux).

## Use the staged directory

Keep `abi/include` and `abi/bindings` together for relative header lookups.
Start with the [C and Rust examples](README.md#try-the-same-request-in-c-and-rust)
or a binding's README. Skip the source build steps. On Linux, from inside
the staged directory, try the shared library directly.

```sh
export STREAMING_ABI_LIB_DIR="$PWD/lib"
export STREAMING_ABI_LIBRARY="$STREAMING_ABI_LIB_DIR/libstreaming_abi.so"
export LD_LIBRARY_PATH="$STREAMING_ABI_LIB_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
PYTHONPATH="$PWD/abi/bindings/python" python3 -B -c \
    'import os, streaming_sdk as sdk; print(sdk.SDK(os.environ["STREAMING_ABI_LIBRARY"]).domains())'
```

| Consumer | Use from the staged directory |
| --- | --- |
| C | Compile with `-Iabi/include -Llib -lstreaming_abi` on Linux. |
| [C++](bindings/cpp/README.md) | Add `abi/bindings/cpp` to CMake and set `STREAMING_ABI_LIBRARY` to the library or Windows import library. |
| [Rust](bindings/rust/README.md) | Use the path dependency `abi/bindings/rust` with `STREAMING_ABI_LIB_DIR` set. |
| [Python](bindings/python/README.md) | Use the absolute library path as above. |
| [Go](bindings/go/README.md) | Replace the module with `abi/bindings/go` and set `CGO_LDFLAGS="-L$STREAMING_ABI_LIB_DIR"`. |
| [C#](bindings/csharp/README.md) | Reference `abi/bindings/csharp/Streaming.Sdk.csproj` and make the shared library discoverable. |
| [Java and Kotlin](bindings/jvm/README.md) | Build the JARs and JNI library with CMake in `abi/bindings/jvm` using the same library setting as C++. |
| [Swift and Objective-C](bindings/apple/README.md) | Use the local package at `abi/bindings/apple` and add `lib` to the link and runtime search paths. |

The directory also contains the [contract tables](contracts/), operation
guides and public native provider headers at their original relative paths.
Build scripts, embedded providers and full qualification suites referenced by
the guides require the source checkout. Supply the platform dependencies of
your selected library and any providers separately. Review their licenses
before distribution. Staging includes the project license files present
in the checkout and bundled component notices at their original paths.
Check the notices and source requirements of any additional dependencies
before distributing a build.
