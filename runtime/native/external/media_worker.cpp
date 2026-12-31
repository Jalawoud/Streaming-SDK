// Runs only in the SDK sandbox. A single dispatch thread owns every role
// exported by one library. This preserves shared state without admitting
// external code to the built-in worker or the player.
#include "data_wire.h"
#include "draw_wire.h"
#ifdef STREAMING_APPLE_SURFACE_WORKER
#include "apple_port.h"
#endif
#include "video_wire.h"
#include "input_wire.h"
#include "planes.h"
#include "repair_worker.h"
#include "stream_wire.h"
#include "audio.h"
#include "platform.h"
#include "pixel_surface.h"
#include "../../../modules/client/legacy_settings.h"
#ifndef _WIN32
#include <sys/socket.h>
#endif
#include "apis_worker.h"
#include "chain_worker.h"
#if defined(_WIN32) && !defined(STREAMING_MEDIA_HEADLESS)
#include <SDL_main.h>
#endif
#include <cstdlib>
#include <cstring>
#include <map>
#include <utility>

namespace external {
namespace {
struct PixelViews {
  PixelSurface pixels, scratch;
  void clear() { scratch.clear(); pixels.clear(); }
  bool map(uintptr_t handle, size_t n, bool layer) {
    if (layer) return pixels.map_layer(handle, n);
    if (!pixels.map(handle, n, false)) return false;
#ifdef __linux__
    // A failed private mapping falls back to the ordinary writable copy.
    scratch.map(handle, n, true, true);
#endif
    return true;
  }
  uint8_t *reset_private() {
#ifdef __linux__
    // Even if the worker wrote and restored the same bytes last time,
    // discard every private page before exposing a new input frame.
    if (scratch.data && !madvise(scratch.data, scratch.size, MADV_DONTNEED)) return scratch.data;
#endif
    return nullptr;
  }
};

bool map_pixels(PixelViews &views, size_t size, bool layer) {
#ifdef _WIN32
  uint64_t handle;
  if (!read_exact(&handle, sizeof(handle))) return false;
  const bool ready = views.map(uintptr_t(handle), size, layer);
  CloseHandle(reinterpret_cast<HANDLE>(uintptr_t(handle)));
#elif defined(__linux__)
  char tag;
  iovec iov{&tag, 1};
  alignas(cmsghdr) char control[CMSG_SPACE(sizeof(int))]{};
  msghdr msg{};
  msg.msg_iov = &iov;
  msg.msg_iovlen = 1;
  msg.msg_control = control;
  msg.msg_controllen = sizeof(control);
  ssize_t n;
  do { n = recvmsg(wire::input, &msg, MSG_CMSG_CLOEXEC); } while (n < 0 && errno == EINTR);
  const auto *c = CMSG_FIRSTHDR(&msg);
  if (n != 1 || !c || c->cmsg_level != SOL_SOCKET || c->cmsg_type != SCM_RIGHTS ||
      c->cmsg_len != CMSG_LEN(sizeof(int))) return false;
  int fd;
  memcpy(&fd, CMSG_DATA(c), sizeof(fd));
  const bool ready = tag == 'G' && !(msg.msg_flags & MSG_CTRUNC) && views.map(uintptr_t(fd), size, layer);
  ::close(fd);
#else
  // Match offer_pixels. Apple workers use bounded copies, without descriptor transfer.
  const bool ready = false;
#endif
  return ready;
}

struct Role {
  PixelViews views;
  Worker worker;
  chain::Chain chain;
  bool bound = false;
  std::string contract;
  StreamingPollLocalFeedbackV1 feedback = nullptr;
  StreamingApplySettingV1 apply = nullptr;
  PublishedSettings published;

  bool inspect(void *library, Profile profile, Reader &in, Bytes &out) {
    std::string id;
    if (!get_string(in, id) || !get_string(in, contract) || in.left()) return false;
    if (profile == Profile::AudioOutput && contract != "audio-output/1") return false;
    if (profile == Profile::GpuEffect && contract != "video-draw/1" && contract != "video-filter/1") return false;
    auto get = reinterpret_cast<StreamingGetProviderV1>(symbol(library, "streaming_get_provider_v1"));
    auto single = reinterpret_cast<const StreamingMediaV1 *(*)()>(symbol(library, "streaming_get_media_v1"));
    // Original v1 packages predate the SDK rename. Resolve only in this
    // isolated worker and apply the same contract and table checks below.
    if (!get && !single) {
      get = reinterpret_cast<StreamingGetProviderV1>(symbol(library, "m7_get_provider_v1"));
      single = reinterpret_cast<const StreamingMediaV1 *(*)()>(symbol(library, "m7_get_media_v1"));
    }
    const auto *api = get ? get(contract.c_str()) : single ? single() : nullptr;
    if (!api || api->version != STREAMING_MEDIA_ABI || api->size < sizeof(*api) ||
        !api->id || !api->contract || api->id != id || api->contract != contract ||
        !api->open || !api->close) return false;
    if (api->capabilities & STREAMING_LOCAL_FEEDBACK_SOURCE) {
      if (contract != "desktop-input/1" && contract != "audio-output/1") return false;
      feedback = reinterpret_cast<StreamingPollLocalFeedbackV1>(
          symbol(library, "streaming_poll_local_feedback_v1"));
      if (!feedback) return false;
    }
    uint64_t callbacks = 0;
    if (video::handles(contract)) callbacks = video::callbacks(api);
    else if (stream::handles(contract)) callbacks = stream::callbacks(api);
    else if (contract == "video-draw/1") callbacks = draw_callbacks(api);
    else if (contract == "data-output/1") {
      if (api->capabilities != STREAMING_DATA_VIEW || api->size < sizeof(StreamingDataOutputV1) ||
          !reinterpret_cast<const StreamingDataOutputV1 *>(api)->submit) return false;
      callbacks = audio::View;
    }
    else if (contract == "audio-output/1") callbacks = audio_callbacks(api);
    else if (is_input(contract)) callbacks = input_callbacks(api);
    if (!callbacks) return false;
    // A picture effect may also paint its own layer. It may not use a
    // layer-only or a planning table to enter this worker.
    if (profile == Profile::GpuEffect && contract == "video-draw/1" && !(callbacks & drawing::Effect)) return false;
    if (contract == "video-draw/1" || contract == "video-filter/1") {
      apply = reinterpret_cast<StreamingApplySettingV1>(symbol(library, "streaming_apply_setting_v1"));
      // Private inspect bit. A plain filter consumes a host-ordered frame,
      // whereas a wrapper must receive and invoke its own continuation.
      if (contract == "video-filter/1" && symbol(library, "streaming_support_v1"))
        callbacks |= WrapsFilter;
      if (apply) callbacks |= AppliesSettings;
      else if (contract == "video-draw/1" && (callbacks & drawing::Effect)) {
        published.lookup = reinterpret_cast<PublishedSettings::Export>(symbol(library, "tsuki_live_v1"));
        if (published.lookup) callbacks |= PublishesSettings;
      }
    }
    worker.api = api;
    worker.pad_telemetry = nullptr;
    worker.pad_telemetry_generation = 0;
    if (contract == "controller-source/1" && api->capabilities != STREAMING_PAD_SNAPSHOT)
      worker.pad_telemetry = reinterpret_cast<StreamingPadTelemetryV1>(
          symbol(library, "streaming_pad_telemetry_v1"));
    if (worker.pad_telemetry) callbacks |= input::telemetry_callback;
#ifdef STREAMING_APPLE_SURFACE_WORKER
    worker.gpu_effect = profile == Profile::GpuEffect;
    if (worker.gpu_effect && apple_port::inbox && contract == "video-draw/1" &&
        symbol(library, "streaming_filter_surface_v1") && (callbacks & drawing::Effect) && !api->capabilities)
      callbacks |= drawing::FilterTarget;
    if (contract == "video-draw/1" && (callbacks & drawing::FilterTarget)) {
      worker.metal = reinterpret_cast<decltype(worker.metal)>(symbol(library, "streaming_metal_effect_v1"));
      worker.prepare_metal =
          reinterpret_cast<decltype(worker.prepare_metal)>(symbol(library, "streaming_metal_prepare_v1"));
      if (worker.metal && worker.prepare_metal) callbacks |= drawing::MetalTarget;
    }
#endif
    append(out, api->capabilities);
    append(out, callbacks);
    return true;
  }

  bool open(Reader &in, Bytes &out) {
    StreamingDrawOpenV1 draw{};
    auto &info = draw.base;
    if (!in.read(info.flags) || !in.read(info.width) || !in.read(info.height) ||
        !in.read(info.fps) || !in.read(info.format) || !in.read(info.channels) ||
        !in.read(info.rate)) return false;
    if ((contract == "video-draw/1" && worker.api->capabilities != STREAMING_DRAW_PLAN) ||
        contract == "video-source/1") {
      Reader peek = in;
      uint32_t tag;
      if (peek.read(tag)) {
#ifndef _WIN32
        if (tag == DrawGL21 || tag == DrawGLES) {
          in = peek;
          draw.backend = tag == DrawGL21 ? STREAMING_DRAW_GL21 : STREAMING_DRAW_GLES;
        }
#endif
        if (contract == "video-source/1" && tag == SourcePixels) {
          in = peek;
          draw.backend = STREAMING_DRAW_PIXELS;
        }
      }
    }
    uint32_t tolerance = 0;
    if (contract == "video-repair/1" && !in.read(tolerance)) return false;
    std::vector<std::pair<std::string, std::string>> values;
    while (in.left()) {
      if (values.size() >= 1024) return false;
      auto &pair = values.emplace_back();
      if (!get_string(in, pair.first) || !get_string(in, pair.second)) return false;
    }
    std::vector<StreamingSettingV1> settings;
    for (const auto &pair : values)
      settings.push_back({pair.first.c_str(), pair.second.c_str()});
    settings.push_back({nullptr, nullptr});
    info.settings = settings.data();
    info.flags |= STREAMING_OPEN_ISOLATED;
    info.size = sizeof(info);
    if (contract == "video-repair/1") return repair::open(worker, info, tolerance);
    if (contract == "video-draw/1") {
      info.size = sizeof(draw);
      if (!draw_open(worker, draw)) return false;
      if (worker.api->capabilities != STREAMING_DRAW_PLAN) {
        uint8_t flags = !!(info.flags & STREAMING_DRAW_ACCELERATED);
#ifdef STREAMING_APPLE_SURFACE_WORKER
        if (flags && worker.metal) flags |= 2;
#endif
        append(out, flags);
      }
      if (published.lookup) append(out, published.open(worker.api->id, values));
      return true;
    }
    if (video::handles(contract)) return video::open(worker, draw);
    if (contract == "audio-output/1") return audio_open(worker, info);
    if (is_input(contract)) return input_open(worker, info);
    worker.context = worker.api->open(&info);
    return worker.context != nullptr;
  }

  void close() {
    if (!worker.context) return;
    views.clear();
    published.close();
    if (contract == "video-draw/1") draw_close(worker);
    else if (video::handles(contract)) video::close(worker);
    else if (contract == "audio-output/1") audio_close(worker);
    else if (is_input(contract)) input_close(worker);
    else worker.api->close(worker.context);
    worker.context = worker.extra = nullptr;
  }

  bool reset() {
    if (contract == "video-draw/1") return draw_reset(worker);
    if (video::handles(contract)) return video::reset(worker);
    if (contract == "audio-output/1") return audio_reset(worker);
    if (is_input(contract)) return input_reset(worker);
    if (worker.api->reset) worker.api->reset(worker.context);
    return true;
  }

  bool reported(Reader &in, Bytes &out) {
    uint32_t op;
    uint64_t now;
    if (!in.read(op) || !in.read(now) || !now) return false;
    bool accepted = true;
    if (contract == "desktop-input/1") {
      StreamingFocusedEventV1 event{};
      auto peek = in;
      if (op != input::Map || !feedback || !peek.read(event) ||
          event.base.kind != STREAMING_FOCUSED_POLL || !input_call(worker, op, in, out))
        return false;
    } else if (contract == "audio-output/1") {
      int32_t status;
      if ((op != audio::Submit && op != audio::Data) || !audio_call(worker, op, in, out) ||
          !Reader(out).read(status)) return false;
      accepted = status == 0;
      if (audio_callbacks(worker.api) & audio::Position) {
        StreamingAudioClockV1 sample{};
        if (accepted) {
          Reader timestamp(reinterpret_cast<const uint8_t *>(&now), sizeof(now));
          Bytes value;
          if (!audio_call(worker, audio::Clock, timestamp, value)) return false;
          if (!value.empty() && !Reader(value).read(sample)) return false;
        }
        append(out, sample);
      }
    } else {
      return false;
    }
    if (feedback) {
      StreamingLocalFeedbackV1 pulse{};
      if (accepted && feedback(worker.context, now, &pulse) != 1) pulse = {};
      append(out, pulse);
    }
    return true;
  }

  bool run(uint32_t instance, uint32_t op, Reader &in, Bytes &out) {
    if (op == Open) return !worker.context && open(in, out);
    if (!worker.context) return false;
    if (op == Close) {
      close();
      return true;
    }
    if (op == Reset) return reset();
    if (op == WithReport) return reported(in, out);
    if (op == ApplySettings && (apply || published.lookup)) {
      std::string key, value;
      if (in.left() > 200 || !get_string(in, key) || !get_string(in, value) ||
          in.left() || key.empty() || key.size() > 64 || value.size() > 128) return false;
      const bool ok = apply ? apply(worker.context, key.c_str(), value.c_str()) == 1
                            : published.set(key, value);
      append(out, uint8_t(ok));
      if (ok && contract == "video-draw/1" && worker.api->capabilities == STREAMING_DRAW_PLAN) {
        StreamingEffectPlanV1 plan{sizeof(plan), 0, 0, 0};
        const auto *table = reinterpret_cast<const StreamingDrawPlanV1 *>(worker.api);
        if (!table->plan || table->plan(worker.context, &plan) != 0) return false;
        append(out, plan);
      }
      return true;
    }
    if ((op == MapFilter && contract == "video-filter/1") ||
        (op == MapLayer && contract == "video-draw/1" && worker.extra)) {
      const bool layer = op == MapLayer;
      uint32_t size;
      if (!in.read(size) || in.left() || !size || size > LIMIT) return false;
      if (layer) {
        if (size != layer_buffer_size(size) || size <= views.pixels.size) return false;
      } else if (views.pixels.data) return false;
      append(out, uint8_t(map_pixels(views, size, layer)));
      return true;
    }
    if ((op == Filter || op == MappedFilter) && contract == "video-filter/1") {
      StreamingFrameMeta frame;
      if (!in.read(frame) || (op == MappedFilter && in.left())) return false;
      const auto size = op == Filter ? in.left() : views.pixels.size;
      const auto *pixels = op == Filter ? in.take(size) : views.pixels.data;
      if (!pixels || !size) return false;
      auto *local = op == MappedFilter ? views.reset_private() : nullptr;
      if (!local) out.assign(pixels, pixels + size);
      chain::Scope scope(chain, instance, Filter, &frame, size);
      if (worker.api->filter(worker.context, local ? local : out.data(), size, &frame) != 0) return false;
      if (local) {
        if (!memcmp(local, pixels, size)) return true;
        out.assign(local, local + size);
        // Full-frame writers are faster on the preallocated writable path.
        views.scratch.clear();
      }
      planes::compact(pixels, out);
      return true;
    }
    if (op == LocalFeedback && feedback) {
      uint64_t now;
      StreamingLocalFeedbackV1 pulse{};
      if (!in.read(now) || in.left()) return false;
      if (feedback(worker.context, now, &pulse) == 1) append(out, pulse);
      return true;
    }
    if (op < 10) return false;
    if (stream::handles(contract)) return stream::run(worker, instance, op, in, out);
    if (op == audio::Data && contract == "data-output/1") {
      data::View value;
      if (!value.decode(in)) return false;
      const auto *t = reinterpret_cast<const StreamingDataOutputV1 *>(worker.api);
      append(out, t->submit(worker.context, &value.view));
      return true;
    }
    if (contract == "video-draw/1") {
      chain::Scope scope(chain, instance, op, nullptr, 0);
      return draw_call(worker, op, in, out, views.pixels);
    }
    if (video::handles(contract)) return video::run(worker, op, in, out);
    if (contract == "audio-output/1") return audio_call(worker, op, in, out);
    return is_input(contract) && input_call(worker, op, in, out);
  }
};

struct Server {
  void *library;
  Profile profile;
  std::map<uint32_t, Role> roles;

  bool dispatch(uint32_t instance, uint32_t op, Reader &in, Bytes &out) {
    if (op == Inspect) {
      if (roles.size() >= 256) return false;
      auto [it, created] = roles.try_emplace(instance);
      if (!created) return false;
      return it->second.inspect(library, profile, in, out);
    }
    auto it = roles.find(instance);
    if (it == roles.end()) return false;
    if (op == Release) {
      it->second.close();
      roles.erase(it);
      return true;
    }
    auto &role = it->second;
    if (!role.worker.api) return false;
    if (op == Bind) {
      if (role.bound || !apis::bind(library, role.contract, in)) return false;
      role.bound = true;
      return true;
    }
    if (!role.bound) return false;
    if (op == Support)
      return !role.worker.context && role.chain.bind(library, role.contract, in);
    return role.run(instance, op, in, out);
  }

  int serve() {
    uint32_t size;
    Bytes request, reply;
    while (read_exact(&size, sizeof(size))) {
      if (size < 8 || size > LIMIT + 8) return 1;
      request.resize(size);
      if (!read_exact(request.data(), size)) return 1;
      Reader in(request);
      uint32_t instance, op;
      if (!in.read(instance) || !in.read(op)) return 1;
      reply.clear();
      const uint8_t ok = dispatch(instance, op, in, reply) && !in.left() && reply.size() <= LIMIT;
      if (!ok) reply.clear();
      const uint32_t length = uint32_t(reply.size()) + 9;
      // Short reports fit beside the header. Larger pictures remain in
      // their checked output allocation and need only one more write.
      uint8_t header[13 + 256];
      memcpy(header, &length, sizeof(length));
      memcpy(header + 4, request.data(), 8);
      header[12] = ok;
      const bool small = reply.size() <= sizeof(header) - 13;
      if (small && !reply.empty()) memcpy(header + 13, reply.data(), reply.size());
      if (!write_all(header, small ? 13 + reply.size() : 13) ||
          (!small && !write_all(reply.data(), reply.size()))) return 1;
    }
    return 0;
  }
};
} // namespace
} // namespace external

int main(int argc, char **argv) try {
  if (!external::setup_pipes()) return 1;
#if defined(_WIN32) && !defined(STREAMING_MEDIA_HEADLESS)
  SDL_SetMainReady();
#endif
  using external::Profile;
  auto profile = Profile::General;
  if (argc > 1 && std::strcmp(argv[1], "--isolated-gpu-effect") == 0) profile = Profile::GpuEffect;
  if (argc > 1 && std::strcmp(argv[1], "--isolated-audio-output") == 0) profile = Profile::AudioOutput;
  // Legacy effect libraries use these names for local shader resources.
  // Only the broker's private snapshots exist here, never the caller's paths.
  if (profile == Profile::GpuEffect) {
#ifdef _WIN32
    if (const auto *pack = _wgetenv(L"STREAMING_SHADER_PACK"))
      _wputenv_s(L"MOONLIGHT_LOSSLESS_SCALING_DLL", pack);
#elif defined(__linux__)
    if (const auto *pack = std::getenv("STREAMING_SHADER_PACK"))
      setenv("MOONLIGHT_LOSSLESS_SCALING_DLL", pack, 1);
    if (const auto *translator = std::getenv("STREAMING_SHADER_TRANSLATOR"))
      setenv("MOONLIGHT_VKD3D_SHADER_PATH", translator, 1);
#endif
  }
#if defined(__linux__) || defined(__APPLE__)
  // Older gamepad launchers marked their streams with a private launch
  // note. Overlays use its presence to select their TV presentation. Do
  // not forward the note, its paths or any reply channel to the worker.
  if (const auto *scene = std::getenv("STREAMING_LAUNCHER_UI")) {
    const auto *leaf = std::strrchr(scene, '.');
    if (leaf && std::strcmp(leaf, ".gamepad") == 0)
      setenv("TSUKI_GAMEPAD_UI_STREAM", "{}", 1);
  }
#endif
#ifdef STREAMING_APPLE_SURFACE_WORKER
  if (profile == Profile::GpuEffect && std::getenv("STREAMING_SURFACE_HANDSHAKE")) apple_port::connect();
#endif
  auto *library = external::load_library(profile);
  if (!library) return 1;
  // Close and Release have already run the per-role cleanup callbacks on
  // normal shutdown. On EOF the private worker has no more services to
  // provide. Do not run arbitrary library exit handlers or global C++
  // destructors after the host has closed the only channel.
  const int status = external::Server{library, profile, {}}.serve();
  std::_Exit(status);
} catch (...) {
  return 1;
}
