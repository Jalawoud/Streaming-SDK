# Windows native SDK

Match the host, DLL and Rust target architectures. A C or C++ plugin that exports the v1 table needs only the [headers](../include/). The host links the runtime. Both sides must use the default packing and the C calling convention.

## Build on Windows

Use a Visual Studio x64 developer shell with CMake 3.20 or later, C11 and C++17 compilers, and a Rust toolchain with the x64 MSVC target. Run from `portable/`.

```powershell
cmake -S . -B build/win64 -A x64 -DVIBESHINE_PORTABLE_TARGET=x86_64-pc-windows-msvc -DVIBESHINE_PORTABLE_SHARED=ON
cmake --build build/win64 --config Release
ctest --test-dir build/win64 -C Release --output-on-failure
cmake --install build/win64 --config Release --prefix "$PWD/install/win64"
Compress-Archive -Path install/win64/* -DestinationPath vibeshine-portable-win64.zip
```

The archive contains the runtime DLL, import library, headers, [CMake package](../build.md) and standalone examples. Place `vibeshine_portable.dll` beside the host executable. For an embedded runtime, set `VIBESHINE_PORTABLE_SHARED=OFF` and use a separate build and install directory.

Pass the plugin's trusted absolute path as UTF-8. Convert native UTF-16 paths explicitly. The loader searches beside that DLL and in System32 for dependencies. Keep private runtime dependencies beside the plugin or link them statically. Loaded modules remain resident for the life of the process. Close each instance to release its resources, then restart the host before replacing a DLL.

For C hosts, `vs_open_with_rollback` reports the cleanup result separately if a plugin factory returns a table that the host cannot accept. C++ hosts can use `Host::load(path, on_rollback)`. Ship the matching runtime and import library when using these entry points. The original `vs_open` and `Host::load(path)` remain available for applications using an earlier v1 runtime.

## Cross-check the same DLLs from Linux

This check needs MinGW-w64 GCC and G++, the `x86_64-pc-windows-gnu` Rust standard library, CMake, Wine and winepath. Run from `portable/` with a dedicated Wine prefix.

```sh
export WINEPREFIX="$PWD/build/wine-sdk"
export WINEDLLOVERRIDES="winemenubuilder.exe=d;mscoree,mshtml="
mkdir -p build
wineboot -u
for variant in ON OFF; do
    cmake -S . -B "build/mingw-$variant" \
        -DCMAKE_TOOLCHAIN_FILE="$PWD/windows/mingw-x64.cmake" \
        -DCMAKE_BUILD_TYPE=Release -DVIBESHINE_PORTABLE_SHARED="$variant"
    cmake --build "build/mingw-$variant"
    ctest --test-dir "build/mingw-$variant" --output-on-failure
done
```

Each build runs a C host and a C++ host against both plugin DLLs. The toolchain links compiler runtimes into the test executables and fixtures. Wine exercises the Windows loader and ABI. Run the Windows build as well to cover native MSVC and OS behavior.

## Observe a D3D11 texture

A `VS_D3D11` plane carries a borrowed shared NT handle from `IDXGIResource1::CreateSharedHandle`. Use `ID3D11Device1::OpenSharedResource1` on a compatible device to import it. The offset selects a subresource. Keep the host handle open, finish all reads and release the imported texture before returning. A producer must finish its writes first. The observer receives no keyed mutex or shared fence.

The [D3D11 test](d3d11.cpp) requests a software device, exports a read-only handle and verifies the same pixel in a C++ observer and in the host after plugin close. It skips if the device or shared handle export is unavailable. For headless Wine checks, supply a graphics implementation with NT resource sharing under a virtual display. Wine's built-in D3D11 implementation may lack this capability.

## Ship a shared x64 package for both toolchains

After the shared MinGW build, install the SDK to a fresh prefix. Optionally add import libraries for MSVC using LLVM's `llvm-readobj` and `llvm-dlltool`.

```sh
cmake --install build/mingw-ON --prefix "$PWD/build/win64-sdk"
sh windows/msvc-imports.sh "$PWD/build/win64-sdk"
```

The installed CMake package picks the appropriate import library for each compiler. Both toolchains use the same DLL. Static libraries are specific to their toolchain.

For Java and Kotlin, build with `-DVIBESHINE_BUILD_JVM=ON` and follow the [JVM guide](../jvm/). Add the SDK's `bin` directory to the Java process's `PATH`. Setting only `-Djava.library.path` locates the JNI bridge but leaves its shared runtime dependency unresolved. A native host embedding a JVM also needs the JDK's `bin` and `bin/server` directories on its process path.
