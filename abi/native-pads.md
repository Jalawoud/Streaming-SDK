# Controller providers

Open the [native endpoint](native.md) with a trusted application callback and call `media.open` with `{"contract":"controller-source/1"}`. Methods use the selected provider on the endpoint thread. They work with [base battery](../client/include/media_provider.h) and [extended controller](../client/include/provider_extensions.h) tables. No controller pointers cross the language boundary.

Poll with `media.controllers`. The result contains up to 16 records with the primary controller first. Read telemetry after each poll on the same endpoint. The methods below share the `media.pad.` prefix.

| Method | Input | Result |
| --- | --- | --- |
| `capabilities` | Empty | Callback availability for `battery`, `battery_at`, `attached`, `details`, `surface`, `attributes`, `feedback` and `payload` |
| `count` | Empty | Records in the last poll, including unrouted entries. Zero before polling and after reset, disable or failed poll |
| `attached` | Index 0–15 | True for a polled primary or an additional entry the provider routes. False for missing entries |
| `battery` | Index 0–15 | `[state,percent]` or null when detached or unavailable. Index zero uses the primary callback. Other indices use `battery_at` only if attached |
| `details` | Empty | Primary device, buttons, capabilities, fingers, contact, motion and sensor fields of StreamingPadDetailsV2, or null |
| `surface` | Positive surface index | Additional fingers and contact data for the primary controller, or null. Use 1 for the second surface |
| `attributes` | Required byte count 1–256 | Raw primary device descriptor of exactly the requested length |

Battery states are unknown (0), absent (1), discharging (2), charging (3), plugged in (4) and full (5). Percentages range from 0 to 100, with 255 for unknown. Invalid telemetry returns a failure for that reading. The poll stays usable. Contact coordinates and pressure are normalized. Sensor arrays hold acceleration in m/s² and angular velocity in degrees per second. The application selects the appropriate descriptor length for its negotiated family and capabilities.

## Brokered snapshots

The [controller assist example](../client/examples/controllers/README.md)
uses the alternative `STREAMING_PAD_SNAPSHOT` layout. Its
`media.pad.capabilities` result contains `map` and `feedback_at`. A trusted
application supplies the approved values. These calls do not enumerate or
open devices.

* `media.pad.map` takes an array of 0–16 snapshot objects, up to 16 KiB.
  Use the field names in `StreamingPadSnapshotV1`, omitting `reserved`.
  Missing fields default to zero. Each token must be nonzero. Slots 0–15
  and tokens must each be unique within the array. The output is one
  `{buttons,lt,rt,lx,ly,rx,ry}` state per input in the same order.
* `media.pad.feedback_at` takes `slot`, `token` and `kind`, with optional
  `low`, `high` and `duration_ms`. Kinds 0, 1, 2, 5 and 6 follow the
  scalar conventions below. The result is an acceptance boolean. Only a
  pair in the latest successful map is valid. Empty, failed or replaced
  maps, reset, disable and close invalidate previous pairs. The host
  enforces stops even if the callback rejects them.

For example, mapping `[{"token":9,"slot":2,"buttons":4096}]` selects only
player three. A subsequent `{"slot":2,"token":9,"kind":1,"low":800}`
asks whether the mapper accepts a proposed pulse. The caller keeps
exclusive ownership of the real device and decides whether to apply it.

## Effects

Send a JSON object to `media.pad.feedback`. For example, `{"kind":5,"low":200,"high":400,"duration_ms":20}` requests a short local pulse. Kind is required. Optional sequence, low, high and duration_ms default to zero.

| Kind | Meaning |
| --- | --- |
| 0 | Reset |
| 1 | Low and high motor intensities |
| 2 | Trigger intensities |
| 5 | Local motor intensities with duration_ms from 1 to 250 |
| 6 | Motion rate, with low selecting accelerometer (1) or gyro (2) and high specifying rate |

For `media.pad.payload`, supply a JSON header of at most 1024 bytes, LF, then one binary record. Kind 3 carries 1–240 stereo frames of 48 kHz signed 16-bit little-endian PCM. Kind 4 carries a native report of 1–65535 bytes. For example, send `{"kind":3,"sequence":42}` followed by LF and four bytes for one stereo sample. The sequence defaults to zero.

Extended providers receive these records through the data view callback. Legacy feedback accepts up to 960 bytes and rejects larger reports before dispatch. Scalar and payload calls return JSON null after synchronous delivery. The application remains responsible for device selection, focus, negotiated capabilities and arbitration between local and remote effects.
