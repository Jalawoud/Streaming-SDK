# Try the installed Streaming SDK

Run these commands from the SDK installation prefix. Put the build directory somewhere writable.

```sh
cmake -S share/doc/StreamingPortable/examples -B examples-build -DCMAKE_PREFIX_PATH="$PWD" -DCMAKE_BUILD_TYPE=Release
cmake --build examples-build --config Release
ctest --test-dir examples-build -C Release --output-on-failure
```

The examples require CMake 3.20 or later, C11 and C++17. They use only the installed package, so they can run without Cargo. Each session host loads both session plugins, checking that the same compiled module works in either host.

| Source | Role | CMake dependency |
| --- | --- | --- |
| `tests/session_plugin.c` | C plugin | `Streaming::Headers` |
| `cpp/session_plugin.cpp` | C++ plugin | `Streaming::Headers` |
| `tests/conformance.c` | C host and ABI tests | `Streaming::Portable` |
| `cpp/conformance.cpp` | C++ host and binding tests | `Streaming::Cpp` |
| `tests/media_plugin.c` | Sample counter | `Streaming::Headers` |
| `tests/media_host.c` | C media host | `Streaming::Portable` |

Both session plugins recommend a stick deadzone of 4096, right stick Y inversion and 50% rumble. The host decides whether to apply each preference. The `example.session` interface reports the last event received by that plugin instance.

The media host explicitly shares two synthetic frames with the counter. It checks that the pixels stay unchanged and an invalid layout never reaches the plugin. The first sample triggers a deliberate warning, and the second succeeds with a clean result.

Export `streaming_plugin_v1` with C linkage and default visibility. Use `VS_EXPORT` in C or the `STREAMING_PLUGIN` macro in C++. Load only trusted native modules and dependencies using an absolute path. They execute inside the host process. Keep handles alive until their last synchronous call returns.
