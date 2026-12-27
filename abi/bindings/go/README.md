# Go binding

Use Go 1.21 or newer, cgo, a C compiler and an SDK checkout with the public
`abi/include/streaming.h` header. Build the native library with the features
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

Each endpoint uses a dedicated goroutine pinned to its opening OS thread.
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

Domain method names and byte payloads are the same as the C API. Read each
domain's contract before using borrowed resources. Copying a message does
not extend the lifetime of handles referenced inside it.

Set `STREAMING_VECTORS` to an absolute path to the shared TSV conformance
suite before running `go test -race -count=1 .`. Each row uses a fresh
endpoint and compares the response byte for byte.
