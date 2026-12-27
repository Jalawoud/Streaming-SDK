# .NET 8

Reference `Streaming.Sdk.csproj` and put the native `streaming_abi` library on the
platform loader path. Use a synchronous `using` block. The SDK requires the
opening thread for calls and cleanup, so there is no finalizer and no async
thread switching within the block.

```cs
using Streaming.Sdk;
using System.Text;

using var endpoint = new Endpoint("bridge");
Console.WriteLine(Encoding.UTF8.GetString(endpoint.Call("domains")));
```

Pass raw bytes or UTF-8 JSON according to the domain contract. A managed reply
is a copy. Supply an optional thread-safe `InvokePeer` delegate to the constructor
for callbacks. Its input span is borrowed until it returns. The SDK retains the
delegate for the registration lifetime. Throw `StreamingException` with a
nonzero status and a log-safe diagnostic to report a specific error. Other
exceptions become generic failures. Calls on the same endpoint during a callback
are rejected.

Use `new Endpoint(domain, config, peer, peerReleased)` or
`new Endpoint(services, domain, config, peer, peerReleased)` to receive one
notification for each peer the SDK retains. The callback may run before the
constructor returns, even if open fails, or on a different thread after
disposal. A service such as `desktop.slot` retains its original provider.
Validation failures before retention cause no notification. Keep the
callback thread-safe. The binding contains cleanup exceptions.

On Linux, from this directory with the SDK built in the default debug location,
run `LD_LIBRARY_PATH=../../target/debug dotnet run --project tests/Conformance.csproj`.
Append `-- --bridge-only` for a build without state.
Set `STREAMING_VECTORS` to the shared TSV fixture to run the byte-exact
cross-language checks in the full suite.

## Native resources and callback scope

`endpoint.BindBytes("blob", data)` installs an immutable, pinned copy. Rebind
to replace it or call `endpoint.Unbind("blob")`. A peer can use
`Endpoint.ViewBytes("payload")` to copy a granted byte view and
`Endpoint.Service("echo", input)` to call a granted reverse service. Both
operations require the current callback thread and scope.

Use `BindNative` and `WithNativeView` only in trusted unsafe code. Supply a
correctly typed, aligned, synchronized pointer and a non-null owner that
keeps the resource alive at its fixed address. Never derive pointers from
request data. Native references can outlive the endpoint and release on
another thread. The binding roots the owner through final release. It does
not pin an arbitrary managed owner or prevent explicit disposal. Never
store, transfer, release or rebind a borrowed pointer.

To return a pooled frame or free native storage after the last use, call
`BindNative(name, kind, address, length, owner, release)`. The SDK invokes
`release` exactly once when it drops the last native reference, possibly on
another thread after unbind or disposal. The owner stays rooted throughout
the callback. Cleanup exceptions are contained. If the SDK rejects the
registration, cleanup stays with the caller and the callback never runs.
The five-argument overload only roots the owner.

## Sharing and presentation

```cs
using var store = endpoint.Share("store");
using var other = new Endpoint([store], "bridge");
```

Only the exported capability transfers. A service can cross threads and
outlive its source. Dispose it once all opens finish. Each receiving endpoint
stays on its own opening thread.

`Endpoint.Present(next => next(), () => Presentation.Accepted)` invokes a
synchronous hook. The hook can skip submission or forward it once. A second
forward returns `Used`, and expired or wrong-thread forwards return `Invalid`.
Managed callback exceptions return `Failed`. Domain-specific negative codes
round-trip as `Presentation` values.
