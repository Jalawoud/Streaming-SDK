#pragma once
#include <stddef.h>

/* Process-lifetime resources owned by the private test host. The code does
   not link the SDK. Every registration goes through the language under test. */
typedef struct {
    const char *name, *kind;
    const void *address;
    size_t length;
} PeerSlot;

#if (defined(__linux__) && !defined(__ANDROID__)) || defined(_WIN32)
#ifdef __cplusplus
extern "C"
#endif
#if defined(_WIN32) && defined(STREAMING_PEER_BUILD_FIXTURE)
__declspec(dllexport)
#endif
const PeerSlot *peer_slot(size_t index);
#else
static inline const PeerSlot *peer_slot(size_t index) {
    (void)index;
    return NULL;
}
#endif
