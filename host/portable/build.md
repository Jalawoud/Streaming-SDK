# Build and consume the native SDK

A host links the runtime. A standalone C or C++ plugin that only exports the plugin table needs the headers alone. An installed SDK lets both projects build with their native compilers.

## Build from source

Run these commands in `portable/`. Use CMake 3.20 or later, a C compiler, Rust with Cargo and edition 2024 support, and a C++17 compiler for the tests. Use the same architecture and platform ABI for the host, runtime and plugin.

```sh
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release
cmake --build build --config Release
ctest --test-dir build -C Release --output-on-failure
cmake --install build --config Release --prefix "$PWD/sdk"
```

This builds a static host runtime by default. CTest runs all four combinations of C and C++ session hosts and plugins. A separate [media host](tests/media_host.c) passes borrowed pixels to a [counter plugin](tests/media_plugin.c) and checks its report. The plugins compile against the public headers without linking the runtime. The installed `share/doc/StreamingPortable/examples` project lets you repeat these checks with just the installed package and a native toolchain.

- Pass `-DSTREAMING_PORTABLE_SHARED=ON` to build the runtime as a shared library. Ship the runtime with your host, including the DLL beside the executable on Windows or a suitable loader path on Linux and macOS. Pick a different install prefix for each variant.
- Pass `-DBUILD_TESTING=OFF` on the initial configure to omit the tests. A source subproject leaves tests and installation off by default. Override with `STREAMING_PORTABLE_TESTS` and `STREAMING_PORTABLE_INSTALL`.
- Pass `-DSTREAMING_BUILD_JVM=ON` to include the [JNI bridge](jvm/). See the [Android](android/), [Apple](apple/) and [Windows](windows/) builds for platform packaging.
- The build uses the native Cargo target unless you supply `-DSTREAMING_PORTABLE_TARGET=<Rust target triple>`. Cross builds require a matching CMake toolchain, Rust standard library and Cargo linker configuration. Build one architecture per build directory. The runtime always uses Cargo's release profile and its checked-in lockfile, with artifacts kept under the CMake build directory.

## Link a host or build a plugin

Set `CMAKE_PREFIX_PATH` to the installed SDK prefix when configuring your project. For a C++ host and a C++ plugin, use the following targets.

```cmake
cmake_minimum_required(VERSION 3.20)
project(StreamTools LANGUAGES CXX)
find_package(StreamingPortable 1 CONFIG REQUIRED)

add_executable(my_host host.cpp)
target_link_libraries(my_host PRIVATE Streaming::Cpp)

add_library(my_plugin MODULE plugin.cpp)
target_compile_features(my_plugin PRIVATE cxx_std_17)
target_link_libraries(my_plugin PRIVATE Streaming::Headers)
set_target_properties(my_plugin PROPERTIES
    CXX_VISIBILITY_PRESET hidden VISIBILITY_INLINES_HIDDEN YES)
```

For a C host, enable C in `project`, include `<streaming_portable.h>` and link `Streaming::Portable`. A C plugin can use `Streaming::Headers` directly. Export `streaming_plugin_v1` with `VS_EXPORT` and C linkage. See the [C fixture](tests/session_plugin.c) and [C++ example](cpp/session_plugin.cpp).

To build the runtime alongside your host, replace `find_package` with the following line. Set `STREAMING_SDK` to the SDK source checkout.

```cmake
add_subdirectory("${STREAMING_SDK}/portable" "${CMAKE_CURRENT_BINARY_DIR}/portable" EXCLUDE_FROM_ALL)
```

Use a trusted absolute path when opening a module. Keep plugin files and their dependencies under the same access controls as the host executable. The native ABI executes code inside the host process.
