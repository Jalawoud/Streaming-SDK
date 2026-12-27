# Streaming SDK for C++17

The header-only binding calls [the v1 C API](../../include/streaming.h). Link the
shared `streaming_abi` library and enable C++ exceptions. In an application
using CMake, pass `-DSTREAMING_ABI_LIBRARY=/absolute/path/to/libstreaming_abi.so`
at configuration time or let CMake search the system library paths. On Windows
use the import library and put the DLL on the runtime search path.

```cmake
add_subdirectory(abi/bindings/cpp)
target_link_libraries(my_app PRIVATE Streaming::Cpp)
```

Use the same domain, method names and payloads as a C client. Configuration
defaults to `{}`. An endpoint owns its registration and closes at scope exit.

```cpp
#include <streaming.hpp>

std::string round_trip() {
    streaming::Endpoint state("state");
    state.call("files.write", R"({"area":"temporary","name":"x","data":[0,255,42]})");
    return state.call("files.read", R"({"area":"temporary","name":"x"})");
}
```

For binary payloads, pass a string or a view with an explicit byte count. Results
are owned strings, including any embedded zero bytes. A peer may receive calls
on multiple threads. Its input views expire when it returns. Capture state by
value or use shared ownership, and synchronize any mutable state.

```cpp
streaming::Endpoint bridge("bridge", "{}",
    [](std::string_view method, std::string_view input) {
        if (method != "invoke")
            throw streaming::Error(STREAMING_UNSUPPORTED, "unknown callback");
        return std::string(input);
    });
auto reply = bridge.call("invoke", std::string_view("\0\xff", 2));
bridge.close();
```

Handle `streaming::Error` with `status()` and `message()`. A peer can throw
this type to return a status and a log-safe UTF-8 diagnostic. Other exceptions
in the peer become a generic failure. Keep the endpoint alive on its opening
thread through all calls. Calls and explicit close reject thread misuse and
reentry. Destroying a live endpoint on a foreign thread or during its own
callback terminates the process. Use explicit `close()` for observable teardown
errors. Repeated calls to `close()` after success are harmless.

Run conformance tests from the SDK root with a library containing both
`bridge` and `state`.

```sh
cmake -S abi/bindings/cpp -B build/cpp -DBUILD_TESTING=ON \
  -DSTREAMING_ABI_LIBRARY="$PWD/abi/target/debug/libstreaming_abi.so"
cmake --build build/cpp
ctest --test-dir build/cpp --output-on-failure
```

Set `STREAMING_VECTORS` to the absolute path of the shared TSV fixture when
running CTest to include it in `cpp_state`. Each nonempty row contains the
domain, config, method, input and exact expected response, separated by tabs.
Each row runs with a fresh endpoint.
