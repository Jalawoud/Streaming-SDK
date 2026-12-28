# C++17 host and plugin API

Include [streaming_portable.hpp](../include/streaming_portable.hpp) with C++ exceptions enabled. Link a host to `Streaming::Cpp`. A plugin built with `Streaming::Headers` exports the C table and owns its C++ objects. C++ standard library containers, exceptions and allocator responsibilities stay inside the module that created them. The host and plugin must target the same platform and architecture. See [building the SDK](../build.md) for CMake targets and installation.

## Load a trusted module

This host reads a profile, records activation and checks the resulting phase. Build [the matching plugin](session_plugin.cpp) and give this program its absolute path as UTF-8.

```cpp
#include <streaming_portable.hpp>
#include <iostream>

int main(int argc, char** argv) {
    if (argc != 2) return 2;
    using namespace streaming;
    Host host([](const Warning& w) {
        std::cerr << w.warning << " " << w.reason << " " << w.outcome;
        if (w.audit_id) std::cerr << " audit=" << *w.audit_id;
        std::cerr << '\n';
    });
    try {
        auto plugin = host.load(argv[1], {});
        StreamInfo stream;
        stream.session_id = 1;
        stream.generation = 1;
        stream.width = 1920;
        stream.height = 1080;
        stream.fps = 60;
        stream.controller = true;

        auto plan = plugin.prepare(stream);
        std::cout << plan.stick_deadzone.value_or(0) << '\n';
        plugin.event(stream, Phase::Activated);
        auto reply = plugin.invoke({"example.session", 1, "phase", {}}, 1);
        return reply.value == Bytes{VS_ACTIVATED} ? 0 : 1;
    } catch (const Error& e) {
        std::cerr << e.what() << '\n';
        return 1;
    }
}
```

The demo prints `4096`. The second argument `{}` sends any startup rollback warning and audit receipt to the host sink. Supply a separate `WarningSink` there to route cleanup diagnostics elsewhere. The primary startup error remains unchanged. Use `host.load(path)` with older runtimes that only expose `vs_open`.

Use `plugin.capabilities()` to check for optional `prepare`, `event`, `invoke` and `observe` callbacks before using them. Their presence grants no access and says nothing about support for an individual service method. In a streaming application, use an operator-approved module and dependencies. Loading it runs native code with the host's privileges. Build the stream from the actual negotiated settings. Use the session ID and generation together to distinguish attempts. Only apply recommendations compatible with local policy and enabled devices. An absent preference leaves the host's choice intact. An explicit `false` or `0` is meaningful. Deadzones must be 0–32767 and both percentages 0–100. The runtime validates the full plan before returning it.

## Write a plugin

Supply only the operations you implement. Use `STREAMING_PLUGIN` once at global scope for a shared library. The factory runs for each instance. Session plugins can export the shorter v1 table for older hosts. A plugin with an observer requires a host that accepts the full table.

```cpp
#include <streaming_portable.hpp>
using namespace streaming;

Hooks profile() {
    Hooks hooks;
    hooks.prepare = [](const StreamInfo& stream, const Services&) {
        StreamPlan plan;
        if (stream.controller) plan.stick_deadzone = 4096;
        return plan;
    };
    return hooks;
}

STREAMING_PLUGIN(profile)
```

For bundled C++ code, omit the export and use `auto plugin = host.attach(profile());`. For a linked v1 C factory, call `host.create(factory)` with an optional second argument for rollback diagnostics. A C or JNI factory can instead pass its initialized `vs_plugin` table to `host.attach_raw(table)`. Success transfers the context and clears the table. Failure leaves the table with the caller, which must invoke its supplied destroy function once. A failed `attach(Hooks)` already runs its own rollback.

## Services and outcomes

- A host can supply a scoped service as the second argument to `Host`. Each `Hooks::prepare` and `Hooks::event` receives a borrowed `const Services&`. Call `services.invoke(request, capacity)` only during that callback. Use `Hooks::invoke` for the reverse direction. Both return `Reply<Bytes>`.
- Bind service access to the verified plugin identity. Check its grants, exact interface ID, major version and operation before doing work. A host without a service grants no calls. Share a host across plugins only if they can use the same policy and callbacks. Synchronize shared callback state when instances run on different threads.
- Service payloads are byte vectors. Set the smallest adequate reply capacity. The maximum and default are 1 MiB. A reply exceeding the supplied capacity fails with `VS_LIMIT`. No automatic retry occurs.
- A plain plan, byte vector or `Outcome{}` acknowledges fulfillment. Return `Reply<StreamPlan>{plan, Outcome::fallback(reason, effect, audit_id)}` or `Outcome::degraded(...)` to explain a changed result. Use `plugin.prepare_with_outcome(stream)` to inspect both the plan and its outcome. The audit ID is optional. Preserve it on forwarding.
- Throw `Error(VS_DENIED, reason, effect, audit_id)` or another appropriate status for a failed operation. Use single-line, log-safe UTF-8 explanations up to 255 bytes each. Arbitrary exceptions become generic failures so their contents stay private. The host receives `Error::status()` and `Error::outcome()`. A failed recommendation never authorizes stream rejection or termination.
- Keep the warning sink nonblocking. It receives changed outcomes, and a throwing sink leaves the result intact. The host still decides fallback, admission and termination.

## Observe media without copying

A host must explicitly authorize media access for the selected plugin. This bundled example measures a single packet on the calling thread.

```cpp
#include <streaming_portable.hpp>

std::size_t measure(const streaming::StreamInfo& stream, const streaming::Bytes& opus) {
    using namespace streaming;
    std::size_t bytes = 0;
    Hooks hooks;
    hooks.observe = [&](const StreamInfo&, const MediaView& media) {
        if (const auto* packet = std::get_if<OpusPacket>(&media.content))
            bytes = packet->bytes.size;
        return Outcome{};
    };
    auto plugin = Host{}.attach(std::move(hooks));
    plugin.observe(stream, {1, 0, OpusPacket{{opus.data(), opus.size()}}});
    return bytes;
}
```

`MediaView` carries the sequence, source timestamp in nanoseconds and a variant. Inspect `CpuVideo` for typed pixel formats and strided planes, `CodedVideo` for codec, keyframe and invalidation flags, or `OpusPacket` for encoded audio. Payloads use immutable byte views. Plane descriptors stay on the stack.

`DmaBufVideo` preserves the DRM fourcc, modifier, plane file descriptors, offsets, strides and acquire fences. Honor every applicable fence and modifier. `NativeVideo` borrows a ready D3D11 handle and subresource, CVPixelBuffer or AHardwareBuffer. The host guarantees valid resources, readiness and lifetime. The runtime verifies descriptor layout. Finish reads before returning and never retain, mutate or close the borrowed handles. An observation failure leaves media delivery under host control.

## Lifetime

Each move-only `Plugin` keeps the host callbacks alive. Serialize calls, moves and closure. Callbacks are synchronous and may run on different threads on later invocations. Avoid reentry, retaining borrowed references or blocking a streaming thread. Run optional providers on supervised workers with a bounded wait when responsiveness matters. Keep a retiring instance alive until its last callback returns.

Capture owned resources with RAII. Use `Hooks::cleanup` for fallible release work. Destruction closes automatically. Explicit `close()` returns a status and consumes the instance even when cleanup reports failure. A later close is harmless. A nested close during a callback returns `VS_BUSY` and leaves the active instance intact. The runtime keeps the module image loaded for the process lifetime.

Run the [conformance executable](conformance.cpp) with the controller module path. Optionally append the [media fixture](../tests/media_plugin.c) and then the [rejected plugin fixture](../tests/rejected_plugin.c) to test startup rollback. These tests exercise dynamic and linked instances, both service directions, optional values, media pointer identity, synthetic native surface descriptors, diagnostics, recovery, rollback and exactly-once cleanup.
