// Runs only in the SDK sandbox. A single dispatch thread owns every role
// exported by one library. This preserves shared state without admitting
// external code to the built-in worker or the player.
#include "media_wire.h"
#include "platform.h"
#ifdef _WIN32
#include <SDL_main.h>
#endif
#include <cstdlib>
#include <map>
#include <utility>

namespace external {
namespace {
struct Role {
  Worker worker;
  std::string contract;

  bool inspect(void *library, Reader &in, Bytes &out) {
    std::string id;
    if (!get_string(in, id) || !get_string(in, contract) || in.left()) return false;
    auto get = reinterpret_cast<StreamingGetProviderV1>(symbol(library, "streaming_get_provider_v1"));
    auto single = reinterpret_cast<const StreamingMediaV1 *(*)()>(symbol(library, "streaming_get_media_v1"));
    if (!get && !single) {
      get = reinterpret_cast<StreamingGetProviderV1>(symbol(library, "m7_get_provider_v1"));
      single = reinterpret_cast<decltype(single)>(symbol(library, "m7_get_media_v1"));
    }
    const auto *api = get ? get(contract.c_str()) : single ? single() : nullptr;
    if (!api || api->version != STREAMING_MEDIA_ABI || api->size < sizeof(*api) ||
        !api->id || !api->contract || api->id != id || api->contract != contract ||
        !api->open || !api->close || (api->capabilities & STREAMING_LOCAL_FEEDBACK_SOURCE)) return false;
    uint64_t callbacks = 0;
    if (contract == "video-filter/1") callbacks = api->filter && !api->capabilities;
    else if (contract == "video-draw/1") callbacks = draw_callbacks(api);
    else if (contract == "audio-output/1") callbacks = audio_callbacks(api);
    else if (is_input(contract)) callbacks = input_callbacks(api);
    if (!callbacks) return false;
    worker.api = api;
    append(out, api->capabilities);
    append(out, callbacks);
    return true;
  }

  bool open(Reader &in) {
    StreamingDrawOpenV1 draw{};
    auto &info = draw.base;
    if (!in.read(info.flags) || !in.read(info.width) || !in.read(info.height) ||
        !in.read(info.fps) || !in.read(info.format) || !in.read(info.channels) ||
        !in.read(info.rate)) return false;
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
    info.size = sizeof(info);
    if (contract == "video-draw/1") {
      info.size = sizeof(draw);
      return draw_open(worker, draw);
    }
    if (contract == "audio-output/1") return audio_open(worker, info);
    if (is_input(contract)) return input_open(worker, info);
    worker.context = worker.api->open(&info);
    return worker.context != nullptr;
  }

  void close() {
    if (!worker.context) return;
    if (contract == "video-draw/1") draw_close(worker);
    else if (contract == "audio-output/1") audio_close(worker);
    else if (is_input(contract)) input_close(worker);
    else worker.api->close(worker.context);
    worker.context = worker.extra = nullptr;
  }

  bool reset() {
    if (contract == "video-draw/1") return draw_reset(worker);
    if (contract == "audio-output/1") return audio_reset(worker);
    if (is_input(contract)) return input_reset(worker);
    if (worker.api->reset) worker.api->reset(worker.context);
    return true;
  }

  bool run(uint32_t op, Reader &in, Bytes &out) {
    if (op == Open) return !worker.context && open(in);
    if (!worker.context) return false;
    if (op == Close) {
      close();
      return true;
    }
    if (op == Reset) return reset();
    if (op == Filter && contract == "video-filter/1") {
      StreamingFrameMeta frame;
      if (!in.read(frame) || !in.left()) return false;
      const auto size = in.left();
      const auto *pixels = in.take(size);
      out.assign(pixels, pixels + size);
      if (worker.api->filter(worker.context, out.data(), size, &frame) != 0) return false;
      // Draw plugins often use the filter only to remember decoded planes.
      // Avoid another full-frame transfer when the visible data is unchanged.
      if (memcmp(pixels, out.data(), size) == 0) out.clear();
      return true;
    }
    if (op < 10) return false;
    if (contract == "video-draw/1") return draw_call(worker, op, in, out);
    if (contract == "audio-output/1") return audio_call(worker, op, in, out);
    return is_input(contract) && input_call(worker, op, in, out);
  }
};

struct Server {
  void *library;
  std::map<uint32_t, Role> roles;

  bool dispatch(uint32_t instance, uint32_t op, Reader &in, Bytes &out) {
    if (op == Inspect) {
      if (roles.size() >= 256) return false;
      auto [it, created] = roles.try_emplace(instance);
      return created && it->second.inspect(library, in, out);
    }
    auto it = roles.find(instance);
    if (it == roles.end()) return false;
    if (op == Release) {
      it->second.close();
      roles.erase(it);
      return true;
    }
    return it->second.worker.api && it->second.run(op, in, out);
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
      if (!write_all(&length, sizeof(length)) || !write_all(request.data(), 8) ||
          !write_all(&ok, sizeof(ok)) || !write_all(reply.data(), reply.size())) return 1;
    }
    return 0;
  }
};
} // namespace
} // namespace external

int main() try {
  if (!external::setup_pipes()) return 1;
#ifdef _WIN32
  SDL_SetMainReady();
#endif
  auto *library = external::load_library();
  if (!library) return 1;
  // Close and Release have already run the per-role cleanup callbacks on
  // normal shutdown. On EOF the private worker has no more services to
  // provide. Do not run arbitrary library exit handlers or global C++
  // destructors after the host has closed the only channel.
  const int status = external::Server{library, {}}.serve();
  std::_Exit(status);
} catch (...) {
  return 1;
}
