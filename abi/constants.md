# Public SDK constants

Open `bridge` with an empty configuration and call `constants`. Every
binding uses the same [C operation](catalog.md#bridge). The request is
an unquoted UTF-8 symbol prefix. Empty input returns all available values.
Use ASCII letters, digits, underscores and colons. Other bytes, including
a C string terminator, produce `STREAMING_INVALID`.

The reply is a JSON object with sorted, fully qualified Rust paths as keys.
Matching is case-sensitive. A missing prefix returns `{}`. For an exact
lookup, read the requested key from the object because other keys may
start with the same text. The [base inventory](parity/constants/public.tsv)
and [Windows additions](parity/constants/windows.tsv) give each symbol's
canonical spelling, representation and route.

For example, pass `streaming_host_sdk::client::access::operations::VIEW` to
retrieve the operation name used in a client access request.

```json
{"streaming_host_sdk::client::access::operations::VIEW":"stream.view"}
```

## C

On an open bridge, pass the method name and prefix as byte spans. The
writer must copy or consume the result during the call. A nonzero return
code means the writer may have received a diagnostic.

```c
#include "streaming_sdk.h"

int32_t read_view(streaming_endpoint *bridge, streaming_write write, void *ctx) {
    static const uint8_t method[] = STREAMING_METHOD_BRIDGE_CONSTANTS;
    static const uint8_t key[] = "streaming_host_sdk::client::access::operations::VIEW";
    return streaming_call_v1(bridge,
        (streaming_bytes){method, sizeof method - 1},
        (streaming_bytes){key, sizeof key - 1}, write, ctx);
}
```

## Rust

Use the byte-oriented call so the binding sends the prefix without JSON
quotes. The returned vector contains the UTF-8 JSON reply.

```rust
use streaming_sdk::{Endpoint, Result, catalog};

fn read_view() -> Result<Vec<u8>> {
    let mut bridge = Endpoint::open(catalog::DOMAIN_BRIDGE, b"")?;
    bridge.call(
        catalog::METHOD_BRIDGE_CONSTANTS,
        b"streaming_host_sdk::client::access::operations::VIEW",
    )
}
```

## Reading values

- Identifiers and hook names are strings. Limits, flags, codes and masks
  are numbers. Arrays retain their declared order. Byte arrays use integers
  from 0 through 255. Durations have `secs` and `nanos` fields.
- Method descriptors contain `interface`, `major`, `min_minor` and
  `operation`. Update descriptors contain `id`, `target`, `contract`,
  `bundled` and the byte `limit`. Validation stays inside the SDK.
- Identity plans and color matrices use the SDK's JSON representation.
  Callback groups contain grant names. Face maps contain destination
  indices. System apps contain pairs of system key and numeric control ID.
- Public `*_ENV` strings identify worker protocol fields. Reading the
  names confers no rights. Discovery never reads the process environment
  or returns live grants, process handles, function pointers or addresses.

Only the linked target's compiled values appear. For example, Apollo
permission masks require `host-modules`, viewer plugin values require
`client-managers` or `client`, and the host encoder update descriptor
requires the Linux FFmpeg provider. A published identifier does not
guarantee a configured provider or permission to call it.

Two values depend on runtime selection. [`keymap.keys`](keymap.md)
resolves the active signed host key map. Querying `bridge.constants`
leaves selection untouched and exposes the bundled table under
`streaming_host_input::host::KEYS`. [`portable.capabilities`](portable.md)
reports the active plugin's observation support, which can override the
`Plugin::OBSERVE_MEDIA` trait default.
