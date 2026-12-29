// Portable check of the SDL-free worker dispatcher. The Windows GNU runtime
// test separately exercises a full worker and independently built DLLs.
#include "input_wire.h"
#include <cassert>
#include <cstdio>
using namespace external;
using namespace external::input;

template<class Event, class Report>
static void check(Worker &worker, Op operation, const Event &event) {
  StreamingOpenV1 info{};
  info.size = sizeof(info);
  assert(input_callbacks(worker.api) == bit(operation));
  assert(input_open(worker, info));
  for (const unsigned capacity : {17u, 1u}) {
    Bytes bytes, out;
    append(bytes, event);
    append(bytes, capacity);
    Reader restricted(bytes);
    assert(!input_call(worker, Controllers, restricted, out));
    Reader in(bytes);
    const auto ok = input_call(worker, operation, in, out);
    if (capacity > 16) {
      assert(!ok && out.empty());
      continue;
    }
    Reader reply(out);
    int32_t n = 0;
    Report record{};
    assert(ok && reply.read(n) && n == 1 && reply.read(record) && !reply.left());
    if constexpr (std::is_same_v<Report, StreamingDesktopReportV1>) assert(record.x == 82);
    else assert(record.base.x == 82);
  }
  assert(input_reset(worker));
  input_close(worker);
}

int main() {
  StreamingMapperV1 table{};
  auto &base = table.base;
  base.contract = "desktop-input/1";
  base.size = sizeof(base);
  base.open = [](const StreamingOpenV1 *) -> void * { static int context; return &context; };
  base.reset = base.close = [](void *) {};
  base.desktop = [](void *, const StreamingDesktopEventV1 *event, StreamingDesktopReportV1 *out, uint32_t cap) {
    assert(event->kind == STREAMING_KEY_DOWN && event->code == 71 && cap == 1);
    out[0] = {STREAMING_SEND_KEY, 0, 82, 1};
    return 1;
  };
  Worker worker{&base};
  StreamingFocusedEventV1 event{};
  event.base.kind = STREAMING_KEY_DOWN;
  event.base.code = 71;
  check<StreamingDesktopEventV1, StreamingDesktopReportV1>(worker, Desktop, event.base);
  base.desktop = nullptr;
  base.size = sizeof(table);
  base.capabilities = STREAMING_EXTENDED_ROLE;
  table.map = [](void *, const StreamingFocusedEventV1 *event, StreamingInputReportV1 *out, uint32_t cap) {
    assert(event->base.kind == STREAMING_KEY_DOWN && event->base.code == 71 && cap == 1);
    out[0].base = {STREAMING_SEND_KEY, 0, 82, 1};
    return 1;
  };
  check<StreamingFocusedEventV1, StreamingInputReportV1>(worker, Map, event);
  base.contract = "controller-source/1";
  base.capabilities = 0;
  base.controllers = [](void *, StreamingControllerV1 *, uint32_t) { return 0; };
  assert(input_callbacks(&base) == 0);
  std::puts("Host-fed basic and extended desktop events passed. Legacy SDL controller polling stayed disabled.");
}
