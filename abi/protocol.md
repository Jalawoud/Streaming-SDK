# Client protocol extensions

Use domain `protocol`. All requests and replies are UTF-8 JSON. This adapter calls the [host SDK worker routers](../host/src/client/worker.rs). The host still owns identity verification, grants, request projections, route selection, and decisions about whether to accept a proposal.

## Publish a worker or dispatch locally

Open with one of these configurations.

* `{}` uses the ordinary SDK protocol defaults.
* `{"manifest":{"query":["theme"]},"callbacks":["interpret","plan"],"artwork":{"3":[12,13,14]}}` supplies a [Manifest](../host/src/client.rs), selected foreign callbacks and optional artwork by numeric ID. A peer is required for callbacks. The SDK implements omitted operations, `describe`, `segment` and paged `artwork`.
* `{"listener":{"interface":"sample.discovery","stages":["before_auth"]}}` exposes only the chosen [request hooks](../host/src/client/hooks.rs) under a standalone interface. A peer must implement `event`. The router verifies the caller and stage before invoking it.

`descriptor` returns the interface ID, major, minor and available operation names. `publish` serves a fresh endpoint on the private worker stdio channel until EOF, returning JSON null. Use it once in a dedicated worker process and keep stdout reserved for the SDK. The SDK handles the scoped and ordinary handshakes. Install and authorize the worker through the host's normal signing and registration process.

For trusted local dispatch, supply the verified caller at the host boundary. Do not forward arbitrary request data as an invocation. Calling `dispatch` with the following body runs the SDK validation operation.

```json
{"caller":"builtin:moonlight","operation":"validate","payload":{}}
```

Use `run` with the same envelope for direct [Operation::run](../host/src/client.rs) dispatch on a trusted protocol endpoint. It supports `describe`, `artwork` and all nine callback operations below. The caller must be the host adapter. Supply a complete action body and matching size instead of worker transfer metadata. Local actions may exceed the worker frame size within the SDK body or control packet limit. For frame observations, supply decoded `datagrams` with an empty body and zero size. The adapter checks ordering, frame sequence and timing through the SDK datagram encoder. Use `dispatch` for segmented worker exchanges or standalone listener hooks.

An ordinary successful reply is `{"result":{"Ok":true},"decision":{"disposition":"Fulfilled"}}`. A rejected invocation returns `result.Err` with the SDK decision. Inspect both the ABI return code and the operation outcome. Invalid envelopes, setup errors, unknown ABI methods and transport failures use ABI error codes. Local dispatch and publishing require separate endpoints so partial object transfers cannot cross the boundary.

## Implement callbacks

During a protocol or listener callback and during `invoke` or `respond` on a service, the peer can call `streaming_service_v1` with method `diagnostic` and an SDK [Diagnostic](../host/src/logging.rs), such as `{"level":"Info","message":"Action observed"}`. It returns JSON null after submission to the invocation logger. This capability expires at callback return. A separate decision is still required.

Each selected callback receives the typed SDK input as JSON and returns a [Completion](../host/src/outcome.rs). For instance, the `validate` callback may return `{"result":true,"decision":{"disposition":"Fulfilled"}}`. A missing or inconsistent disposition fails the operation. On changed outcomes include the SDK warning, reason, effect, operation and action. Keep diagnostics safe to log. A callback failure never decides the fate of a stream.

| Method | Input | Callback result |
| --- | --- | --- |
| event | Event | Advice |
| interpret | Request | Profile |
| validate | settings values | boolean |
| action | ActionRequest | Action |
| discovery | DiscoveryFacts | Discovery |
| page | Page | Row array |
| menu | SessionFacts | SessionMenu |
| plan | Launch | Plan |
| stream | StreamUpdate | StreamPlan |

See [client types](../host/src/client.rs), [routes](../host/src/client/routes.rs), [catalog](../host/src/client/projection.rs), [menu](../host/src/client/controls.rs) and [launch](../host/src/client/launch.rs). The SDK reassembles segmented bodies before the one action callback. Its JSON includes an extra `datagrams` array with sequence, udp_bytes, repair, keyframe, begin_ns and end_ns. Preserve unsigned 64-bit integers when decoding.

### C listener

This example requests encryption on every before-auth event it receives. Compile as C11 against `include/streaming.h` and link the streaming ABI library.

```c
#include "streaming.h"
#include <string.h>
#define SPAN(x) ((streaming_bytes){(const uint8_t *)(x), sizeof(x)-1})

static void noop(void *p) { (void)p; }
static void discard(void *p, streaming_bytes b) { (void)p; (void)b; }

static int32_t event(void *p, streaming_bytes method, streaming_bytes input,
                     streaming_write write, void *writer) {
    (void)p; (void)input;
    if (method.len != 5 || memcmp(method.data, "event", 5)) {
        write(writer, SPAN("unknown callback"));
        return STREAMING_UNSUPPORTED;
    }
    write(writer, SPAN("{\"result\":{\"require\":[\"encrypted\"]},"
                       "\"decision\":{\"disposition\":\"Fulfilled\"}}"));
    return STREAMING_OK;
}

int main(void) {
    streaming_peer peer = {1, sizeof(peer), NULL, event, noop, noop};
    streaming_endpoint *ep = NULL;
    int status = streaming_open_v1(SPAN("protocol"),
        SPAN("{\"listener\":{\"interface\":\"sample.discovery\","
             "\"stages\":[\"before_auth\"]}}"),
        &peer, &ep, discard, NULL);
    if (status) return status;
    status = streaming_call_v1(ep, SPAN("publish"), SPAN(""), discard, NULL);
    int closed = streaming_close_v1(ep);
    return status ? status : closed;
}
```

## Register a trusted local service

Services run separately from workers. Only trusted hosts should construct this endpoint or supply its invocations. Use the following configuration for a text service.

```json
{"service":{"id":"sample.data","major":1,"minor":0,"operations":["read"]},
 "grants":[{"owner":"trusted","operations":["read"]}]}
```

After verifying the route, pairing, scope and device policy, the host can call `available`, `invoke` or `respond` with the following shape. The SDK adapter checks the required version and exact grant before entering the peer. Body, parameters and fields default to empty.

```json
{"interface":{"id":"sample.data","major":1,"min_minor":0},"caller":"trusted",
 "operation":"read","device_handle":"d","body":[],"parameters":{},"fields":{}}
```

* `descriptor` returns the registration. `available` returns a boolean. With `dynamic_availability:true`, a peer callback named `available` receives the operation string and returns a boolean before dispatch.
* `invoke` passes the invocation without the interface to the peer. Return a completion with `{"Ok":"text"}` as result, or `{"Err":"Invalid"}` or `{"Err":"Unavailable"}` with a matching failure decision.
* `respond` wraps text with the SDK response constructor. With `binary:true`, the peer implements `respond` directly and returns a completion whose successful result contains an [HTTP Response](../host/src/client/http.rs). The host must still validate it against the route before delivery.

## Client helpers

Protocol and listener endpoints provide these SDK helpers. Pass a single value directly or multiple arguments as a JSON array. Optional results become JSON null.

| Method | Input |
| --- | --- |
| stages | ignored, returns stage, hook name and check eligibility triples |
| guard.applies | [Guard, Event] |
| device.permits | [DevicePolicy, operation, values] |
| source.valid_template, source.path | path string, Source respectively |
| source.parameters, source.overlaps | [Source, Source] |
| range.resolve | [ByteRange, length] |
| display.fps, display.scaled | DisplayMode, [DisplayMode, percentage] respectively |
| gamepad.family, control.lane, adjustment.kind | GamepadMode, ControlDelivery, Adjustment respectively |
| agreement.key, agreement.matches | Agreement, [Agreement, wire string] respectively |
| discovery.ordinary, row | DiscoveryFacts, Entry respectively |
| response.new, response.text, response.json | [Content, bytes], text string, JSON value respectively |
| action.json | ActionRequest |
| session.button, session.by_id, session.by_uuid, session.reserved_title | [SessionBindings, selector] where selector is one action, ID, UUID or title |
| session.launchers | SessionBindings |
| frame.encode_datagrams | [FrameSent, datagrams] |
