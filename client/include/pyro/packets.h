#ifndef STREAMING_PYRO_PACKETS_H
#define STREAMING_PYRO_PACKETS_H

#include <stdint.h>
#include <stddef.h>

// Optional separate, tightly pitched plane destinations. Caller owns all
// three buffers for the duration of one synchronous decode.
typedef struct {
  uint8_t *data[3];
  size_t size[3];
} StreamingPyroPlanes;

// Stable C ABI across the GNU backend and MSVC provider. Offsets are implicit.
typedef struct {
  uint32_t size;
  uint32_t flags;
} StreamingPyroPacket;
enum {
  STREAMING_PYRO_LOST = 1,
  STREAMING_PYRO_RECORD_START = 2,
  STREAMING_PYRO_MAX_PACKETS = 4096,
  STREAMING_PYRO_SKIP_FRAME = -2,
};

#endif
