# Streaming SDK for C++17

The header-only binding calls [the v1 C API](../../include/streaming_sdk.h). Link the
shared `streaming_abi` library and enable C++ exceptions. In an application
using CMake, pass `-DSTREAMING_ABI_LIBRARY=/absolute/path/to/libstreaming_abi.so`
at configuration time or let CMake search the system library paths. On Windows
put the DLL on the runtime search path. For a Cargo MSVC build use the
import library `streaming_abi.dll.lib`. The sibling `streaming_abi.lib` is
the static library. CMake prefers the import library during discovery.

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
this type to return a status and a log-safe UTF-8 diagnostic. The message
preserves empty strings and embedded zero bytes. The binding supplies a
fallback only when the SDK omits the diagnostic callback. Other exceptions
in the peer become a generic failure. Keep the endpoint alive on its opening
thread through all calls. Calls and explicit close reject thread misuse and
reentry. Destroying a live endpoint on a foreign thread or during its own
callback terminates the process. Use explicit `close()` for observable teardown
errors. Repeated calls to `close()` after success are harmless.

## Resources and reverse calls

Use `bind_bytes` to copy binary data into an endpoint slot. A successful bind
replaces any previous registration. In-flight operations keep their existing
reference. Use `unbind` to remove the name. Within a synchronous peer call,
`view_bytes` copies a granted byte view and `service` invokes a granted service.

```cpp
streaming::Endpoint bridge("bridge", {}, [](std::string_view method, std::string_view) {
    auto data = streaming::view_bytes("payload");
    return method == "scoped" ? streaming::service("echo", data) : data;
});
bridge.bind_bytes("blob", std::string_view("\0\xff", 2));
auto length = bridge.call("resource", "blob");
auto copied = bridge.call("scoped", "sample");
bridge.unbind("blob");
```

For trusted native integrations, `bind_native(name, kind, owner, byte_count)`
uses the address in a `std::shared_ptr<const void>`. Use an aliasing shared
pointer to pin a different object that owns the stable address. Pass zero
length for an opaque handle. Match the domain's type, alignment, extent and
synchronization requirements. The SDK may release the owner on another thread
after close. Keep its destructor nonthrowing and any required native code loaded.
Never obtain an address or object type from an untrusted request.

For the [Windows launch table](../../application.md#windows-startup-through-the-trusted-distributor),
the trusted distributor binds `application.launch` with kind `win32.launch`,
an aliasing pointer to the immutable `streaming_application_launch` table
and length `sizeof(streaming_application_launch)`. Pin its policy, context
and callback code together. The raw C callback must catch all exceptions.
Register the authorized job separately and supply a fresh grant per attempt.

Inside a peer, `streaming::with_native_view(name, kind, callback)` passes
`(const void* address, std::size_t length)` to the callback. Finish all work,
including any GPU synchronization, before returning. Never keep, rebind,
transfer or close that borrowed address. View and service grants are scoped
to the calling thread and the current peer invocation.

## Sharing across threads

A `streaming::Shared` object is an opaque capability. Copy it into the worker
that opens a fresh endpoint. Passing a capability preserves the selected
service's state and identity. The source endpoint can close before the open.
Ownership ends automatically with the last copy. Share only with trusted
consumers and pass each service type at most once.

```cpp
streaming::Endpoint source("bridge");
source.call("set", "shared");
auto store = source.share("store");
source.close();
streaming::Endpoint target("bridge", {}, {}, {store});
auto value = target.call("get");
```

## Presentation

Keep the frame in the application. The hook can skip a submission, forward
once, or override the downstream result. Copying the callable does not extend
its lifetime. A second use within the hook returns `STREAMING_PRESENT_USED`.
Late or foreign-thread use returns `STREAMING_PRESENT_INVALID`. Exceptions
in either callback become `STREAMING_PRESENT_FAILED`. Negative error codes
pass through unchanged.

```cpp
auto status = streaming::present(
    [](streaming::PresentNext next) { return next(); },
    [] { return STREAMING_PRESENT_ACCEPTED; });
```

## Tests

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
