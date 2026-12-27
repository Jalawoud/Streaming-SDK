#ifndef STREAMING_LAUNCHER_INPUT_H
#define STREAMING_LAUNCHER_INPUT_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

// client.launcher-input, launcher-input/1. All calls are synchronous on the
// launcher's GUI thread. No C++/Qt/SDL objects or exceptions cross this ABI.
enum StreamingPadFamily {
    STREAMING_PAD_STANDARD, STREAMING_PAD_XBOX, STREAMING_PAD_PLAYSTATION,
    STREAMING_PAD_NINTENDO
};
enum StreamingPadButton {
    STREAMING_PAD_SOUTH, STREAMING_PAD_EAST, STREAMING_PAD_WEST, STREAMING_PAD_NORTH,
    STREAMING_PAD_UP, STREAMING_PAD_DOWN, STREAMING_PAD_LEFT, STREAMING_PAD_RIGHT,
    STREAMING_PAD_L, STREAMING_PAD_R, STREAMING_PAD_COUNT
};

// Report every connected pad once per poll, even if no buttons are down.
// IDs must be stable while connected. Buttons use 1u << StreamingPadButton.
typedef void (*StreamingPadReport)(void *user, uint32_t id, uint32_t family, uint32_t buttons);

// Map newly pressed button bits to a single action bit or zero. The launcher
// suppresses held buttons across focus changes and owns key delivery.
typedef uint32_t (*StreamingPadAction)(uint32_t family, uint32_t pressed);

typedef struct StreamingLauncherInputV1 {
    uint32_t version;  // 1
    uint32_t size;     // bytes including any future trailing fields
    void *(*open)(void);
    // Neither report nor user may be retained. Return 1 on success, 0 on failure.
    int32_t (*poll)(void *context, StreamingPadReport report, void *user);
    // Close device handles. For playback, also relinquish the input subsystem.
    // Resume only on the next poll. Repeated suspension must be safe.
    void (*suspend)(void *context, uint32_t playback);
    void (*close)(void *context);
    StreamingPadAction action;
} StreamingLauncherInputV1;

// A static table, valid until unload. A null context rejects activation.
typedef const StreamingLauncherInputV1 *(*StreamingLauncherInputEntry)(void);
const StreamingLauncherInputV1 *streaming_launcher_input_v1(void);

#ifdef __cplusplus
}
#endif
#endif
