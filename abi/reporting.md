# Reporting and driver declarations

Open `reporting` with `{}`. Use UTF-8 JSON for requests and results.
Pass zero bytes for empty inputs.
Only `report` requires a peer. Supply the trusted host's callback when
opening that handle. Bind the origin and the target inside the callback
and keep a separate handle for each scope.

| Method | Input | Result |
| --- | --- | --- |
| `reason.all` | Empty | Array of all registered reason descriptions |
| `reason.get` | Permanent code such as `"HDR_UNAVAILABLE"` | Description or JSON null for an unknown code |
| `report` | `{"reason":"HDR_UNAVAILABLE","error":"display offline"}` | JSON null on delivery |
| `driver.linux_vibeshine_drm` | Empty | The SDK's Linux display driver ID |
| `driver.new` | `{"id":"linux.vibeshine-drm","requirement":"optional"}` | A declaration without a package hint |
| `driver.valid_id` | Driver declaration | Boolean checking only the identifier |
| `driver.valid_list` | Array of driver declarations | Boolean checking size, IDs, uniqueness and package hints |

Each description includes `reason`, `summary` and the registry's
`classification` (`critical`, `security_policy`, `warning` or
`informational`). The host determines the effective classification and
any stream decision using independently verified evidence.

The SDK Reporter delivers one `reporting.condition` callback synchronously.
Its input adds the optional `error` string or null to the description. Treat
error text as sensitive and untrusted. Use the code and summary in logs.
Return status zero and write an empty response to acknowledge. The response
body is discarded. Receipt confirms delivery only. No network operation,
audit decision or stream enforcement follows from this endpoint alone.

To receive the call site supplied by the SDK Reporter, open with
`{"include_location":true}`. Each callback then includes a `location`
object with `file`, `line` and `column`. This identifies the Rust bridge
call site, which may include a build path. Keep this information inside
the trusted host. Callers cannot set the location on individual reports.

An unknown report code, malformed payload or injected policy field returns
`STREAMING_INVALID`. A missing callback returns `STREAMING_UNSUPPORTED`.
A failed callback returns `STREAMING_FAILED` without reflecting callback
data into diagnostics. Subsequent reports can still succeed.

Driver requirements are `required` or `optional`. Declarations may include
an `install_package` string for setup notes. Validate lists before accepting
them. Constructing a declaration grants no device or installation access.
