#pragma once
#include "streaming.h"

int32_t go_sdk_open(const uint8_t *, size_t, const uint8_t *, size_t,
                    uintptr_t, streaming_endpoint **, uintptr_t);
int32_t go_sdk_call(streaming_endpoint *, const uint8_t *, size_t,
                    const uint8_t *, size_t, uintptr_t);
void go_sdk_reply(streaming_write, void *, const uint8_t *, size_t);
