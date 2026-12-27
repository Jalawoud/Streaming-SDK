#pragma once
#include <stddef.h>

/* Process-lifetime resources owned by the private test host. The code does
   not link the SDK. Every registration goes through the language under test. */
typedef struct {
    const char *name, *kind;
    const void *address;
    size_t length;
} PeerSlot;

#if defined(__linux__) && !defined(__ANDROID__)
#ifdef __cplusplus
extern "C"
#endif
const PeerSlot *peer_slot(size_t index);
#else
static inline const PeerSlot *peer_slot(size_t index) {
    (void)index;
    return NULL;
}
#endif
