# Shared controller input

`streaming-input` converts SDL gamepad snapshots and model identifiers to
streaming controller reports. The player sends these reports. Host USB/IP
profiles also accept the same snapshots. This crate has no runtime dependencies.

The [client input crate](../client/input/README.md) owns SDL keyboard mapping,
device packages and playback policy. The [host input crate](../host/input)
maps virtual keys to HID and evdev codes. The offline `input-map` example
uses both implementations to export and verify signed keyboard maps.
