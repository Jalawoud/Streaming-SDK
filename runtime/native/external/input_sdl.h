#pragma once

#include "provider_extensions.h"

namespace external {
// Private wire types. Tokens last only for the current attachment. No HID
// paths, serial numbers, controller names or process handles cross the pipe.
struct PadState {
  uint32_t token, buttons;
  int16_t axes[6];
  uint16_t family, rumble;
};
struct Snapshot {
  PadState pads[16];
};
struct Feedback {
  uint32_t token, kind;
  uint16_t low, high;
};
static_assert(sizeof(Snapshot) == 16 * 24 && sizeof(Feedback) == 12);

void *sdl_open();
void sdl_policy(void *ctx, void *policy);
void sdl_close(void *ctx);
bool sdl_snapshot(void *ctx, Snapshot &state, bool allow_input = false);
void sdl_feedback(void *ctx, const Feedback &reply, const StreamingFeedbackV1 &requested);
void *sdl_payload_hold(void *ctx);
extern "C" void streaming_pad_payload_release(void *guard);

void *virtual_open();
void virtual_close(void *ctx);
bool virtual_apply(void *ctx, const Snapshot &state);
void virtual_feedback(void *ctx, Feedback &reply);
} // namespace external
