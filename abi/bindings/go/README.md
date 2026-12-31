# Go binding

Use Go 1.21 or newer, cgo, a C compiler and an SDK checkout with the public
`abi/include/streaming_sdk.h` header. Build the native library with the features
your application needs. The Go binding calls the C ABI for every operation
and has no third-party Go dependencies.

From this directory on Linux, with the shared library in `$SDK_LIB`:

```sh
export CGO_ENABLED=1
export CGO_LDFLAGS="-L$SDK_LIB"
export LD_LIBRARY_PATH="$SDK_LIB:${LD_LIBRARY_PATH:-}"
go test -race .
```

Use `go test -race -run 'TestBridge|TestConcurrentClose' .` for a bridge-only
build. The full suite also exercises the state domain.

In a Go application, use a local module replacement so the sibling SDK
header is available:

```sh
go mod edit -replace github.com/Nonary/Streaming-SDK/abi/bindings/go="$SDK_ROOT/abi/bindings/go"
go get github.com/Nonary/Streaming-SDK/abi/bindings/go
```

```go
import sdk "github.com/Nonary/Streaming-SDK/abi/bindings/go"

func domains() ([]byte, error) {
    endpoint, err := sdk.Open("bridge", nil, nil)
    if err != nil {
        return nil, err
    }
    defer endpoint.Close()
    return endpoint.Call("domains", nil)
}
```

`Open` and `OpenShared` use a dedicated goroutine pinned to its opening OS thread.
Always call `Close` to release the handle and thread. Calls can originate on
any goroutine. An overlapping call or close, including callback reentry,
returns `*sdk.Error` with code `sdk.Busy`. Retry closing after pending work
finishes. Closing an already closed endpoint succeeds.

Pass a function as the third argument to `Open` for peer callbacks. The SDK
retains it for the registration lifetime. Callbacks receive an owned copy
of the input, may run concurrently, and must return synchronously. Avoid
`runtime.Goexit` in a callback. A returned `*sdk.Error` preserves its nonzero
code and message. Other errors return `sdk.Failed`. Panics return
`sdk.Panic` without disclosing the panic value.

For a notification when the SDK releases a peer, use
`registration := sdk.PeerRegistration{Invoke: handler, Release: cleanup}`.
Call `registration.Open(domain, config, services...)` or
`registration.WithCurrentThread(domain, config, use, services...)` with or
without shared services. Each native retention causes one cleanup, possibly
before open returns or on another thread after close. A rejected open can
still have retained and released the peer. Validation errors before retention
cause no cleanup. Release must be thread-safe and return normally. The
binding contains cleanup panics.

Domain method names and byte payloads are the same as the C API. Read each
domain's contract before using borrowed resources. Copying a message does
not extend the lifetime of handles referenced inside it.

Set `STREAMING_VECTORS` to an absolute path to the shared TSV conformance
suite before running `go test -race -count=1 .`. Each row uses a fresh
endpoint and compares the response byte for byte.

## Main thread and renderer contexts

Use `WithCurrentThread` for the [client](../../client.md), a
[launcher](../../players.md) with GUI input or an existing graphics context.
It pins the calling goroutine to its current OS thread, opens the endpoint,
runs the supplied function and closes the endpoint before unpinning. Select
the required OS thread first. For a Go program that needs the process's
startup thread, call `runtime.LockOSThread` from `init` in the main package.

```go
import (
    "runtime"
    sdk "github.com/Nonary/Streaming-SDK/abi/bindings/go"
)

func init() { runtime.LockOSThread() }

func runViewer(loop func(*sdk.Endpoint) error, grants ...*sdk.Shared) error {
    config := []byte(`{"name":"Example Viewer","id":"org.example.viewer"}`)
    return sdk.WithCurrentThread(sdk.DOMAIN_CLIENT, config, nil, loop, grants...)
}
```

Keep the event loop and endpoint operations on this goroutine. Pass a peer
as the third argument when needed. A call, bind, share or close from another
thread returns `sdk.Invalid`. Recursive operations return `sdk.Busy`. Calling
`Close` early is safe. After the function returns, operations on a saved
endpoint fail with `sdk.ErrClosed`. If the loop panics, cleanup runs and
the panic continues. Native callbacks still follow the peer rules above.

## Native ownership, callbacks and sharing

Use a library exporting all functions in `streaming_sdk.h`. The package uses
the C ABI both to perform operations and to register Go callbacks. Query
`sdk.ABIVersion()` for the linked version.

- `endpoint.BindBytes("blob", data)` installs an independent copy. Replace
  the slot by binding again or remove it with `endpoint.Unbind("blob")`.
  Native uses already in progress keep their own references.
- Inside a peer callback, `sdk.ViewBytes("payload")` copies a view of kind
  `bytes`. Use `sdk.Service(method, input)` to call an explicitly granted
  reverse service. Both must run in the callback's goroutine before it returns.
- Only trusted native code should call `endpoint.UnsafeBindNative` or
  `sdk.UnsafeWithView`. Supply a real allocation of the documented type
  and size. Never obtain an address from a request. The release closure
  owns a reference even on registration failure. It must retain the backing
  object, native code and synchronization resources until called, potentially
  on another thread after endpoint close. Keep eligible Go memory pinned
  with `runtime.Pinner` until release. Opaque handles have length zero.
  Borrowed views must never escape the synchronous consumer.
  For `dmabuf.fd` and `sync.fd`, use `endpoint.UnsafeBindFD` and
  `sdk.UnsafeWithFD` with the actual descriptor number. The bridge handles
  the ABI encoding. Never convert a descriptor to a Go pointer.
- `source.Share("store")` returns an opaque capability. Pass it to
  `sdk.OpenShared("bridge", nil, nil, service)` on any goroutine. Close the
  service once all intended opens are complete. Each destination retains
  the services it uses independently. Some services, such as `desktop.slot`,
  retain their original provider until the last service user releases it.
- `sdk.Present(hook, downstream)` keeps the frame in Go closures. The hook
  may return `sdk.PresentSkipped` or invoke its `next` function once before
  returning, including inside a nested hook. Calls after expiry or on another thread return
  `sdk.PresentInvalid`. Negative status codes survive the round trip.

Peer, cleanup and presentation callbacks must return normally. Never call
`runtime.Goexit` or testing helpers that do so in a callback. Panics from
presentation hooks and downstream functions map to `sdk.PresentPanic`.
Release panics are contained because native cleanup has no error channel.
