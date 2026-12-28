#pragma once
#include "renderer.h"
#include <pyrowave.h>
Provider *streaming_shared_open(const pyrowave_device_create_info &, int width,
                         int height, bool full, bool ten, bool asyncDecode);
int streaming_shared_decode(Provider *, const uint8_t *, size_t, const StreamingPyroPacket *,
                     size_t, uint32_t, VkCommandBuffer,
                     const pyrowave_gpu_buffers &);
