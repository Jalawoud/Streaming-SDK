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

On Linux, from this directory with the SDK built in the default debug location,
run `LD_LIBRARY_PATH=../../target/debug dotnet run --project tests/Conformance.csproj`.
Append `-- --bridge-only` for a build without state.
Set `STREAMING_VECTORS` to the shared TSV fixture to run the byte-exact
cross-language checks in the full suite.
