#pragma once
#include "streaming_sdk.h"
#include <stdlib.h>

uintptr_t go_sdk_thread(void);
int32_t go_sdk_open(const uint8_t *, size_t, const uint8_t *, size_t,
                    uintptr_t, streaming_shared **, size_t, streaming_endpoint **, uintptr_t);
int32_t go_sdk_call(streaming_endpoint *, const uint8_t *, size_t,
                    const uint8_t *, size_t, uintptr_t);
void go_sdk_reply(streaming_write, void *, const uint8_t *, size_t);
int32_t go_sdk_bind(streaming_endpoint *, const uint8_t *, size_t,
                    const uint8_t *, size_t, const void *, size_t, uintptr_t,
                    uintptr_t, uintptr_t);
int32_t go_sdk_view(const uint8_t *, size_t, const uint8_t *, size_t,
                    streaming_view *, uintptr_t *);
int32_t go_sdk_service(const uint8_t *, size_t, const uint8_t *, size_t, uintptr_t);
int32_t go_sdk_share(streaming_endpoint *, const uint8_t *, size_t,
                     streaming_shared **, uintptr_t);
int32_t go_sdk_present(uintptr_t);
int32_t go_sdk_next(uintptr_t);
