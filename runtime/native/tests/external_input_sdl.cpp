// Exercise both sides of the controller broker with virtual SDL devices.
// Keep the two fixture joysticks separate from the worker's two mirrors.
// From the SDK root (Bash):
// out=$(mktemp -d)
// cc -std=c11 -Wall -Wextra -Werror -Iruntime/native -Iclient/include -c runtime/native/tests/legacy_pad_provider.c -o "$out/legacy-provider.o"
// sources=(runtime/native/tests/external_input_sdl.cpp runtime/native/external/input_sdl_{host,worker}.cpp)
// flags=(-std=c++17 -Wall -Wextra -Werror -Iruntime/native -Iclient/include)
// g++ "${flags[@]}" "${sources[@]}" "$out/legacy-provider.o" $(pkg-config --cflags --libs sdl2) -o "$out/check-pads" && "$out/check-pads"
// clang++ -fsanitize=address,undefined "${flags[@]}" "${sources[@]}" $(pkg-config --cflags --libs sdl2) -o "$out/check-pads-san"
// ASAN_OPTIONS=detect_leaks=0 "$out/check-pads-san"  # when ptrace is unavailable
#define SDL_MAIN_HANDLED
#include "external/input_sdl.h"
#include <SDL.h>
#include <cassert>
#include <cmath>
#include <cstdio>
#include <cstring>

using namespace external;

extern "C" const StreamingMediaV1 *legacy_provider_table(void);
extern "C" uint32_t legacy_provider_count(const void *context);
extern "C" int32_t legacy_provider_last(const void *context, StreamingPadSnapshotV1 *out);
extern "C" void streaming_pad_telemetry_v1(void *context,
                                            const StreamingPadSnapshotV1 *samples,
                                            uint32_t count);

extern "C" bool streaming_pad_policy_apply(const void *policy, SDL_GameController *const *,
                                             uint32_t count, uint16_t *order) {
  const uint32_t grant_mask = policy ? *static_cast<const uint32_t *>(policy) : 0;
  for (uint32_t i = 0; i < count; ++i)
    order[i] = static_cast<uint16_t>(i | 0x4000 | ((grant_mask & (1u << i)) ? 0x8000 : 0));
  return true;
}
extern "C" void streaming_pad_policy_free(void *) {}
extern "C" void *streaming_pad_payload_hold(const void *policy) {
  const uint32_t grant_mask = policy ? *static_cast<const uint32_t *>(policy) : 0;
  return grant_mask ? new uint32_t(grant_mask) : nullptr;
}
extern "C" void streaming_pad_payload_release(void *guard) { delete static_cast<uint32_t *>(guard); }

struct Fixture {
  SDL_Joystick *pad;
  unsigned pulses;
  uint16_t low, high;
  static int SDLCALL rumble(void *ctx, uint16_t low, uint16_t high) {
    auto &f = *static_cast<Fixture *>(ctx);
    f.low = low;
    f.high = high;
    ++f.pulses;
    SDL_version version{};
    SDL_GetVersion(&version);
    return version.minor == 32 && version.patch >= 50;
  }
  void connect(uint16_t vendor, uint16_t product) {
    SDL_VirtualJoystickDesc desc{};
    desc.version = SDL_VIRTUAL_JOYSTICK_DESC_VERSION;
    desc.type = SDL_JOYSTICK_TYPE_GAMECONTROLLER;
    desc.naxes = SDL_CONTROLLER_AXIS_MAX;
    desc.nbuttons = SDL_CONTROLLER_BUTTON_MAX;
    desc.name = "Test controller";
    desc.vendor_id = vendor;
    desc.product_id = product;
    desc.userdata = this;
    desc.Rumble = rumble;
    desc.RumbleTriggers = rumble;
    const int index = SDL_JoystickAttachVirtualEx(&desc);
    assert(index >= 0);
    pad = SDL_JoystickOpen(index);
    assert(pad);
  }
};

int main() {
  SDL_SetMainReady();
  void *host = sdl_open();
  assert(host);
  if (SDL_NumJoysticks() != 0) {
    std::puts("SKIP: run in a test session without real controllers");
    sdl_close(host);
    return 77;
  }
  Fixture first{}, second{};
  first.connect(0x054c, 0x0ce6);
  second.connect(0x045e, 0x028e);
  assert(!SDL_JoystickSetVirtualButton(first.pad, SDL_CONTROLLER_BUTTON_A, 1));
  assert(!SDL_JoystickSetVirtualButton(first.pad, SDL_CONTROLLER_BUTTON_GUIDE, 1));
  assert(!SDL_JoystickSetVirtualAxis(second.pad, SDL_CONTROLLER_AXIS_RIGHTX, -12345));

  Snapshot snapshot{};
  assert(sdl_snapshot(host, snapshot));
  assert(!snapshot.pads[0].buttons && !snapshot.pads[1].axes[2]);
  assert(!SDL_JoystickSetVirtualAxis(second.pad, SDL_CONTROLLER_AXIS_TRIGGERLEFT, 12345));
  assert(sdl_snapshot(host, snapshot, true));
  assert(snapshot.pads[0].token && snapshot.pads[1].token);
  assert(snapshot.pads[0].token != snapshot.pads[1].token);
  assert(snapshot.pads[0].buttons == (1u << SDL_CONTROLLER_BUTTON_A));
  assert(snapshot.pads[1].axes[SDL_CONTROLLER_AXIS_RIGHTX] == -12345);
  assert(snapshot.pads[1].axes[SDL_CONTROLLER_AXIS_TRIGGERLEFT] > 0);
  assert(snapshot.pads[0].family == 2 && snapshot.pads[1].family == 1);
  assert(!snapshot.pads[0].telemetry.token && !snapshot.pads[1].telemetry.token);

  void *worker = virtual_open();
  assert(worker && virtual_apply(worker, snapshot));
  assert(SDL_NumJoysticks() == 4);
  auto *a = SDL_GameControllerOpen(2);
  auto *b = SDL_GameControllerOpen(3);
  assert(a && b && SDL_GameControllerGetVendor(a) == 0x054c);
  assert(SDL_GameControllerGetButton(a, SDL_CONTROLLER_BUTTON_A));
  assert(!SDL_GameControllerGetButton(a, SDL_CONTROLLER_BUTTON_GUIDE));
  assert(!SDL_GameControllerGetButton(b, SDL_CONTROLLER_BUTTON_A));
  assert(SDL_GameControllerGetAxis(b, SDL_CONTROLLER_AXIS_RIGHTX) == -12345);
  assert(SDL_GameControllerGetAxis(b, SDL_CONTROLLER_AXIS_TRIGGERLEFT) ==
         snapshot.pads[1].axes[SDL_CONTROLLER_AXIS_TRIGGERLEFT]);

  Feedback reply{};
  StreamingFeedbackV1 requested{};
  requested.kind = STREAMING_MOTORS;
  requested.low = 123;
  requested.high = 456;
  assert(!SDL_GameControllerRumble(b, 123, 456, 30000));
  virtual_feedback(worker, reply);
  assert(reply.token == snapshot.pads[1].token && reply.kind == STREAMING_MOTORS);
  Feedback changed = reply;
  changed.low++;
  sdl_feedback(host, changed, requested);
  changed = reply;
  changed.kind = STREAMING_TRIGGERS;
  sdl_feedback(host, changed, requested);
  assert(!first.pulses && !second.pulses);
  sdl_feedback(host, reply, requested);
  assert(!first.pulses && second.pulses && second.low == 123 && second.high == 456);
  virtual_feedback(worker, changed);
  assert(!changed.token);
  SDL_GameControllerRumbleTriggers(a, 17, 70, 30000);
  virtual_feedback(worker, changed);
  assert(changed.token == snapshot.pads[0].token && changed.kind == STREAMING_TRIGGERS);
  StreamingFeedbackV1 triggers{};
  triggers.kind = STREAMING_TRIGGERS;
  triggers.low = 17;
  triggers.high = 70;
  sdl_feedback(host, changed, triggers);
  assert(first.pulses && first.low == 17 && first.high == 70);
  assert(second.low == 123 && second.high == 456);
  snapshot.pads[0] = {};
  assert(virtual_apply(worker, snapshot));
  assert(!SDL_GameControllerGetAttached(a) && SDL_GameControllerGetAttached(b));
  SDL_GameControllerClose(a);
  SDL_GameControllerClose(b);
  virtual_close(worker);
  assert(SDL_NumJoysticks() == 2);

  DeviceReview review{};
  review.tokens[1] = reply.token;
  review.share = review.identify = 2;
  assert(sdl_snapshot(host, snapshot, true, false, &review, true, true));
  assert(!snapshot.pads[0].telemetry.token && snapshot.pads[1].telemetry.token == reply.token);
  assert(!review.share && !review.identify && review.rows[1].rumble && !review.rows[1].saved);
  assert(second.low == 123 && second.high == 456); // preserve active remote motors
  assert(!sdl_payload_hold(host));
  review.share = 2;
  assert(sdl_snapshot(host, snapshot, true, false, &review, false, true));
  assert(!snapshot.pads[1].telemetry.token);
  review.share = 2;
  assert(sdl_snapshot(host, snapshot, true, false, &review, true, false));
  assert(!snapshot.pads[1].telemetry.token);

  SDL_JoystickClose(second.pad);
  assert(!SDL_JoystickDetachVirtual(1));
  second.connect(0x045e, 0x028e);
  review.identify = review.share = 2;
  assert(sdl_snapshot(host, snapshot, true, false, &review, true, true));
  assert(snapshot.pads[1].token != reply.token);
  assert(!snapshot.pads[1].telemetry.token);
  unsigned before = second.pulses;
  sdl_feedback(host, reply, requested);
  assert(second.pulses == before);
  review.tokens[1] = review.rows[1].token;
  review.identify = 2;
  assert(sdl_snapshot(host, snapshot, true, false, &review, true, false));
  assert(second.pulses == before + 1 && second.low == 12000 && second.high == 18000);
  assert(!snapshot.pads[1].telemetry.token);
  assert(sdl_snapshot(host, snapshot, false));
  assert(!first.low && !first.high);
  assert(!second.low && !second.high);
  before = second.pulses;
  reply.token = snapshot.pads[1].token;
  sdl_feedback(host, reply, requested);
  assert(second.pulses == before);

  // An independent legacy provider opts in through its standalone symbol.
  // The host supplies only the currently approved sample, then clears
  // the provider's cache on backgrounding or grant withdrawal.
  const StreamingMediaV1 *legacy = legacy_provider_table();
  StreamingOpenV1 info{};
  info.size = sizeof(info);
  void *provider = legacy->open(&info);
  assert(provider);
  uint32_t grant = 1;
  sdl_policy(host, &grant);
  assert(sdl_snapshot(host, snapshot, true, true));
  void *telemetry_guard = sdl_telemetry_hold(host);
  assert(telemetry_guard && !sdl_payload_hold(host));
  streaming_pad_payload_release(telemetry_guard);
  StreamingPadSnapshotV1 approved[16]{};
  const uint32_t approved_count = approved_telemetry(snapshot, approved);
  assert(approved_count == 1);
  streaming_pad_telemetry_v1(provider, approved, approved_count);
  assert(legacy_provider_count(provider) == 1);
  StreamingPadSnapshotV1 observed{};
  assert(legacy_provider_last(provider, &observed));
  assert(observed.token == snapshot.pads[0].token);
  assert(observed.family == 2 && (observed.capabilities & STREAMING_PAD_MOTORS));

  assert(sdl_snapshot(host, snapshot, true, false));
  assert(snapshot.pads[0].buttons == (1u << SDL_CONTROLLER_BUTTON_A));
  assert(!snapshot.pads[0].telemetry.token && !snapshot.pads[1].telemetry.token);
  review.tokens[0] = snapshot.pads[0].token;
  review.share = 1;
  assert(sdl_snapshot(host, snapshot, true, false, &review, true, true));
  assert(review.rows[0].saved && !snapshot.pads[0].telemetry.token);
  streaming_pad_telemetry_v1(provider, nullptr, 0);
  assert(legacy_provider_count(provider) == 0);
  grant = 0;
  sdl_policy(host, &grant);
  assert(!sdl_telemetry_hold(host));
  assert(sdl_snapshot(host, snapshot, true, true));
  for (const auto &pad : snapshot.pads) assert(!pad.telemetry.token);
  streaming_pad_telemetry_v1(provider, nullptr, 0);
  assert(legacy_provider_count(provider) == 0);
  const uint32_t retired_token = snapshot.pads[0].token;
  const SDL_JoystickID retired_id = SDL_JoystickInstanceID(first.pad);
  SDL_JoystickClose(first.pad);
  for (int i = 0; i < SDL_NumJoysticks(); ++i) {
    if (SDL_JoystickGetDeviceInstanceID(i) == retired_id) {
      assert(!SDL_JoystickDetachVirtual(i));
      break;
    }
  }
  first.connect(0x054c, 0x0ce6);
  assert(sdl_snapshot(host, snapshot, true, true));
  for (const auto &pad : snapshot.pads) {
    assert(pad.token != retired_token);
    assert(!pad.telemetry.token);
  }
  streaming_pad_telemetry_v1(provider, nullptr, 0);
  assert(legacy_provider_count(provider) == 0);
  legacy->close(provider);
  SDL_JoystickClose(first.pad);
  SDL_JoystickClose(second.pad);
  assert(!SDL_JoystickDetachVirtual(1));
  assert(!SDL_JoystickDetachVirtual(0));
  sdl_close(host);

  // An unchanged SDL2 source queries its own virtual controller. Mirror
  // grants must not migrate across slots or survive an empty update.
  worker = virtual_open();
  assert(worker && SDL_NumJoysticks() == 0);
  Snapshot exposed{};
  exposed.pads[0].token = 41;
  exposed.pads[1].token = 42;
  exposed.pads[0].family = exposed.pads[1].family = 2;
  auto &sample = exposed.pads[0].telemetry;
  sample.token = 41;
  sample.capabilities = STREAMING_PAD_TOUCH | STREAMING_PAD_GYRO | STREAMING_PAD_POWER;
  sample.battery_state = 2;
  sample.battery_percent = 50;
  sample.fingers[0] = 1;
  sample.contact[0][0][0] = 0.75f;
  sample.contact[0][0][1] = 0.25f;
  sample.contact[0][0][2] = 0.625f;
  sample.motion = 2;
  sample.sensor[1][0] = 180;
  exposed.pads[1].telemetry = sample; // belongs to the wrong device
  assert(virtual_apply(worker, exposed, true));
  a = SDL_GameControllerOpen(0);
  b = SDL_GameControllerOpen(1);
  assert(a && b && a != b);
  assert(SDL_GameControllerGetNumTouchpads(a) == 1 && !SDL_GameControllerGetNumTouchpads(b));
  assert(SDL_GameControllerGetNumTouchpadFingers(a, 0) == 2);
  assert(!SDL_GameControllerGetNumTouchpadFingers(a, 1));
  Uint8 down = 0;
  float x, y, pressure, rate[3]{};
  assert(!SDL_GameControllerGetTouchpadFinger(a, 0, 0, &down, &x, &y, &pressure));
  assert(down && x == 0.75f && y == 0.25f && pressure == 0.625f);
  assert(!SDL_GameControllerGetTouchpadFinger(a, 0, 1, &down, &x, &y, &pressure));
  assert(!down && !x && !y && !pressure);
  assert(SDL_GameControllerHasSensor(a, SDL_SENSOR_GYRO) && !SDL_GameControllerHasSensor(b, SDL_SENSOR_GYRO));
  assert(SDL_GameControllerGetSensorData(a, SDL_SENSOR_GYRO, rate, 3) < 0);
  assert(!SDL_GameControllerSetSensorEnabled(a, SDL_SENSOR_GYRO, SDL_TRUE));
  assert(SDL_GameControllerIsSensorEnabled(a, SDL_SENSOR_GYRO));
  assert(!SDL_GameControllerGetSensorData(a, SDL_SENSOR_GYRO, rate, 3));
  assert(std::abs(rate[0] - 3.14159265f) < 0.00001f && !rate[1] && !rate[2]);
  assert(SDL_JoystickCurrentPowerLevel(SDL_GameControllerGetJoystick(a)) == SDL_JOYSTICK_POWER_MEDIUM);
  assert(SDL_JoystickCurrentPowerLevel(SDL_GameControllerGetJoystick(b)) == SDL_JOYSTICK_POWER_UNKNOWN);
  sample = {};
  assert(virtual_apply(worker, exposed, true));
  assert(!SDL_GameControllerGetAttached(a) && SDL_NumJoysticks() == 2);
  assert(!SDL_GameControllerHasSensor(a, SDL_SENSOR_GYRO));
  assert(SDL_GameControllerGetSensorData(a, SDL_SENSOR_GYRO, rate, 3) < 0);
  assert(!SDL_GameControllerGetNumTouchpads(a));
  SDL_GameControllerClose(a);
  SDL_GameControllerClose(b);
  virtual_close(worker);
  std::puts("Isolated controller mirror, focus, rumble and hotplug passed.");
}
