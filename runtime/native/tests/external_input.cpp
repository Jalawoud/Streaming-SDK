// Standalone callback and boundary test from the SDK root (Bash):
// g++ -std=c++17 -Wall -Wextra -Werror -Iruntime/native -Iclient/include runtime/native/tests/external_input.cpp runtime/native/external/input{,_sdl}_{host,worker}.cpp $(pkg-config --cflags --libs sdl2) -o /tmp/streaming-check-input
// /tmp/streaming-check-input
#define SDL_MAIN_HANDLED
#include "external/input_wire.h"
#include "external/input_sdl.h"
#include <SDL.h>
#include <cassert>

using namespace external;
using namespace external::input;

namespace {
// Fake transport for trusted test callbacks. No shared library or device.
Worker worker{};
bool truncate_reply = false;
unsigned observations = 0;
bool refused = false;
}

bool external::call(void *, uint32_t op, const Bytes &request, Bytes &reply, size_t max_reply) {
  Reader in(request);
  if (op == Arrival && !observations) assert(request.size() == sizeof(StreamingArrivalV1) + 4);
  if (!input_call(worker, op, in, reply) || in.left()) return false;
  assert(reply.size() <= max_reply);
  if (truncate_reply && !reply.empty()) reply.pop_back();
  return true;
}

bool external::with_report(void *, uint32_t, Buffer, Buffer, Bytes &, size_t) { return false; }

extern "C" bool streaming_pad_policy_apply(const void *, SDL_GameController *const *,
                                             uint32_t, uint16_t *) { return false; }
extern "C" void streaming_pad_policy_free(void *) {}
extern "C" void *streaming_pad_payload_hold(const void *) { return nullptr; }
extern "C" void streaming_pad_payload_release(void *) {}

int main() {
  StreamingSessionHooksExV1 plugin{};
  auto &api = plugin.hooks.base;
  api.contract = "session-hooks/1";
  api.size = sizeof(plugin);
  api.capabilities = STREAMING_EXTENDED_FACTS;
  plugin.hooks.arrival = [](void *, const StreamingArrivalV1 *arrival, const uint8_t *unit) {
    assert(arrival->bytes == 4 && unit && unit[0] == 1 && unit[3] == 4);
    ++observations;
  };
  plugin.hooks.poll = [](void *, uint64_t, StreamingProposalV1 *proposal, uint8_t *, uint32_t size) {
    assert(size == 16);
    proposal->tag = 43;
    return int32_t(STREAMING_HOOK_REQUEST);
  };
  assert(!input_callbacks(&api)); // Requires a matching result handler.
  plugin.hooks.result = [](void *, uint32_t tag, int32_t accepted, const uint8_t *body, size_t n) {
    (void)body;
    assert(tag == 43 && !accepted && n == 0);
    refused = true;
  };
  plugin.hooks.message = [](void *, uint32_t, const uint8_t *, size_t) { assert(false); };
  plugin.hooks.connected = [](void *, const uint8_t *, size_t) { assert(false); };
  plugin.prepare = [](void *, const uint8_t *, size_t) -> int32_t { assert(false); };
  plugin.counters = [](void *, const StreamingCountersV1 *totals) {
    assert(totals->decoded == 8);
    ++observations;
  };

  StreamingSessionHooksExV1 proxy{};
  auto &host = proxy.hooks.base;
  host.contract = api.contract;
  host.capabilities = api.capabilities;
  worker.api = &api;
  assert(!input_table(&host, 0));
  assert(!input_table(&host, bit(Controllers)));
  assert(!input_table(&host, bit(Arrival) | bit(Map)));
  const auto selected = bit(Arrival) | bit(Counters) | bit(Poll) | bit(Result);
  assert((input_callbacks(&api) & selected) == selected);
  assert(input_table(&host, selected));
  assert(!proxy.hooks.message && !proxy.hooks.connected && !proxy.prepare);
  const uint8_t payload[4] = {1, 2, 3, 4};
  StreamingArrivalV1 arrival{};
  arrival.bytes = sizeof(payload);
  proxy.hooks.arrival(nullptr, &arrival, payload);
  StreamingCountersV1 totals{};
  totals.decoded = 8;
  proxy.counters(nullptr, &totals);
  StreamingProposalV1 proposal{};
  uint8_t buffer[16]{};
  assert(proxy.hooks.poll(nullptr, 100, &proposal, buffer, sizeof(buffer)) == STREAMING_HOOK_REQUEST);
  assert(proposal.tag == 43 && !proposal.length);
  proxy.hooks.result(nullptr, proposal.tag, 0, nullptr, 0);
  assert(observations == 2 && refused);
  Bytes reply;
  assert(!call(nullptr, Arrival, {1}, reply, 0));
  assert(!call(nullptr, 64, {}, reply, 0));

  StreamingMapperV1 mapper{};
  mapper.base.contract = "desktop-input/1";
  mapper.base.capabilities = STREAMING_EXTENDED_ROLE;
  mapper.base.size = sizeof(mapper);
  mapper.base.reset = [](void *) {};
  mapper.map = [](void *, const StreamingFocusedEventV1 *event, StreamingInputReportV1 *out, uint32_t capacity) {
    if (!capacity) return int32_t(STREAMING_DESKTOP_DEFAULT);
    out->base.kind = STREAMING_LOCAL_ACTION;
    out->base.x = STREAMING_LOCAL_STATS;
    return int32_t(event->base.width);
  };
  StreamingMapperV1 desktop{};
  desktop.base.contract = mapper.base.contract;
  desktop.base.capabilities = mapper.base.capabilities;
  Host desktop_host{};
  desktop_host.capabilities = mapper.base.capabilities;
  worker.api = &mapper.base;
  assert(!input_table(&desktop.base, bit(Desktop)));
  assert(input_table(&desktop.base, input_callbacks(worker.api)));
  StreamingFocusedEventV1 event{};
  event.base.kind = STREAMING_FOCUSED_POLL;
  StreamingInputReportV1 report{};
  assert(desktop.map(&desktop_host, &event, &report, 0) == STREAMING_DESKTOP_DEFAULT);
  event.base.width = 2;
  assert(desktop.map(&desktop_host, &event, &report, 1) == -1 && !report.base.kind);
  event.base.width = 1;
  truncate_reply = true;
  assert(desktop.map(&desktop_host, &event, &report, 1) == -1 && !report.base.kind);
  truncate_reply = false;
  assert(desktop.map(&desktop_host, &event, &report, 1) == 1 && report.base.kind == STREAMING_LOCAL_ACTION);
  assert(!call(nullptr, Arrival, {}, reply, 0));

  StreamingPadSourceV2 pad{};
  pad.controller.base.contract = "controller-source/1";
  pad.controller.base.capabilities = STREAMING_ROLE_V2;
  assert(!input_table(&pad.controller.base, bit(Controllers) | bit(BatteryAt)));
  assert(!input_table(&pad.controller.base, bit(Controllers) | bit(Battery)));
  assert(input_table(&pad.controller.base, bit(Controllers) | bit(BatteryAt) | bit(Attached)));
}
