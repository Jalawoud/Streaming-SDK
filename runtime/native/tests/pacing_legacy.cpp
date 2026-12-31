#include "../../../modules/client/core-vrr/legacy_stats.h"
#include <cassert>

int main() {
  using namespace legacy_timing;
  Stats stats{};
  stats.size = sizeof(stats);
  stats.count = 65; // after wrap, entry zero is the most recent commit
  stats.vrr = stats.possible = stats.active = 1;
  stats.ring[0] = {82, 44000, 101, 330, 1, 25, 7, -42, 0, -123, 112, 31, 333};
  stats.queue[0] = 640;
  assert(!detail(nullptr, 82, 44000).id);
  assert(!detail(&stats, 82, 44000).id);
  stats.open = 1;
  assert(!detail(&stats, 81, 44000).id && !detail(&stats, 82, 43999).id);
  auto sample = detail(&stats, 82, 44000);
  assert(sample.id == 82 && sample.submitted_us == 44000 && sample.rtp == 101);
  assert(sample.queue_us == 640 && sample.drawing_us == 330 && sample.buffer_us == 7);
  assert(sample.correction_us == -42 && sample.error_us == 0);
  assert(sample.flags == (STREAMING_DETAIL_PACED | STREAMING_DETAIL_VRR |
    STREAMING_DETAIL_POSSIBLE | STREAMING_DETAIL_ACTIVE | STREAMING_DETAIL_QUEUE));
  stats.ring[0].flags |= 8;
  stats.size = offsetof(Stats, queue);
  sample = detail(&stats, 82, 44000);
  assert(sample.id && !sample.queue_us && !(sample.flags & STREAMING_DETAIL_QUEUE));
  assert(sample.error_us == 31 && sample.flags & STREAMING_DETAIL_PLANNED);
  --stats.size;
  assert(!detail(&stats, 82, 44000).id);
  stats.size = sizeof(stats);
  stats.ring[0].flags = 32;
  assert(!detail(&stats, 82, 44000).id);
  stats.ring[0].flags = 0;
  stats.vrr = 2;
  assert(!detail(&stats, 82, 44000).id);
  return 0;
}
