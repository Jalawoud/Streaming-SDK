# CPU video layers

Open a [native media session](native.md) with `video-filter/1`. Resolve the active filter index with `media.claim` and `["video-filter",0]`. A wrapper handles its own supported providers. These calls use the [StreamingVideoLayerV2 extension](../client/include/provider_extensions.h) and require no native table addresses in the application.

Call `media.layer.capabilities` with the index to check for the five optional callbacks. A provider can either schedule extra pictures or request idle redraws.

## Presenting a real picture

1. Set `media.metadata` and send one exact planar picture to `media.filter`. Use its output as the real picture.
2. For input mapping, `media.layer.viewport` takes the index and returns two normalized rectangles as `[sx,sy,sw,sh,dx,dy,dw,dh]`. A missing viewport callback returns null. Apply the mapping only after a successful presentation.
3. Report the result to `media.layer.submitted` as `[index,false,accepted]`. This records the result even if the provider omitted its submission callback. Only acceptance allows scheduling.

## Scheduling extra pictures

Call `media.layer.schedule` once per accepted real picture on a provider with a schedule callback. Send a JSON header followed by one LF byte and the exact accepted planar picture. Use the same microsecond clock for acceptance and subsequent polls. The optional capacity defaults to four and accepts 1 through 4096.

```json
{"index":0,"accepted_us":100,"interval_us":16000,"capacity":4}
```

The result contains strictly increasing offsets within the interval. For example, `[4000,12000]` makes slot zero available at 4100 µs and slot one at 12100 µs. Each slot expires at the next offset or the end of the interval. The application owns the presentation clock and can skip any slot.

Call `media.layer.extra` with `[index,slot,now_us]` using the original zero-based slot number. Calling early leaves the slot available. A late call or a provider declining the frame consumes the slot and returns zero bytes. A successful proposal returns a full planar picture generated from an independent copy of the accepted picture. Present it only if time remains. Give the renderer zero source metadata for generated frames, then report `[index,true,accepted]` to `media.layer.submitted`. Keep the original metadata on the filter until the schedule finishes.

`media.layer.discard` takes no bytes and releases the saved picture. A new real submission, metadata update, filter pass, reset, disable or close also retires the schedule.

## Idle redraws

Poll `media.layer.redraw` with `[index,now_us]`. False means idle or unsupported. When true, run a new filter pass on the saved pre-filter picture. Present with zero source metadata and report the result as a generated submission. Refresh the viewport for each accepted redraw.
