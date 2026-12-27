# Try the installed Vibeshine SDK

Run these commands from the SDK installation prefix. Put the build directory somewhere writable.

```sh
cmake -S share/doc/VibeshinePortable/examples -B examples-build -DCMAKE_PREFIX_PATH="$PWD" -DCMAKE_BUILD_TYPE=Release
cmake --build examples-build --config Release
ctest --test-dir examples-build -C Release --output-on-failure
```

The examples require CMake 3.20 or later, C11 and C++17. They use only the installed package, so they can run without Cargo. Each session host loads both session plugins, checking that the same compiled module works in either host.

| Source | Role | CMake dependency |
| --- | --- | --- |
| `tests/session_plugin.c` | C plugin | `Vibeshine::Headers` |
| `cpp/session_plugin.cpp` | C++ plugin | `Vibeshine::Headers` |
| `tests/conformance.c` | C host and ABI tests | `Vibeshine::Portable` |
| `cpp/conformance.cpp` | C++ host and binding tests | `Vibeshine::Cpp` |
| `tests/media_plugin.c` | Sample counter | `Vibeshine::Headers` |
| `tests/media_host.c` | C media host | `Vibeshine::Portable` |

Both session plugins recommend a stick deadzone of 4096, right stick Y inversion and 50% rumble. The host decides whether to apply each preference. The `example.session` interface reports the last event received by that plugin instance.

The media host explicitly shares two synthetic frames with the counter. It checks that the pixels stay unchanged and an invalid layout never reaches the plugin. The first sample triggers a deliberate warning, and the second succeeds with a clean result.

Export `vibeshine_plugin_v1` with C linkage and default visibility. Use `VS_EXPORT` in C or the `VIBESHINE_PLUGIN` macro in C++. Load only trusted native modules and dependencies using an absolute path. They execute inside the host process. Keep handles alive until their last synchronous call returns.
