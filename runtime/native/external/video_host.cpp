// Host-owned video callbacks. A worker never names a window, source texture,
// output allocation, decoder clock or graphics API object in the viewer.
#include "video_wire.h"
#include "planes.h"
#include "media_wire.h"
#include "pixel_surface.h"
#ifndef __APPLE__
#include "repair_host.h"
#endif
#include <SDL.h>
#include <algorithm>
#include <condition_variable>
#include <cstdio>
#include <deque>
#include <memory>
#include <mutex>
#include <thread>

namespace external::video {
namespace {
struct Video {
  size_t bytes;
  uint32_t width, height;
  SDL_Window *window;
  std::deque<StreamingFrameMeta> pending;
  PixelSurface input;
  uint32_t fps;
  FilterPair pair{};
  bool attempted = false;
};
Video &state(void *ctx) { return *static_cast<Video *>(static_cast<Host *>(ctx)->extra); }

uint32_t choose_decoder(void *ctx, uint32_t offered) try {
  if (!valid_offer(offered)) return 0;
  Bytes in, out;
  append(in, offered);
  uint32_t selected;
  if (!call(ctx, ChooseDecoder, in, out, sizeof(selected)) ||
      out.size() != sizeof(selected) || !Reader(out).read(selected) ||
      (selected & ~offered)) return 0;
  return selected;
} catch (...) {
  return 0;
}

int32_t send(void *ctx, const uint8_t *unit, size_t size, const StreamingFrameMeta *frame,
             uint32_t independent, const StreamingPyroPacket *packets, size_t count,
             uint32_t critical) try {
  if (!unit || !frame || independent > 1 || !packet_map(packets, count, critical, size)) return -1;
  Bytes in, out;
  in.reserve(sizeof(*frame) + 12 + count * sizeof(*packets));
  append(in, *frame);
  append(in, independent);
  append(in, uint32_t(count));
  append(in, critical);
  append(in, packets, count * sizeof(*packets));
  if (!transfer(ctx, Send, {in.data(), in.size()}, {unit, size}, out, 0)) return -1;
  // A decoder can reorder or discard units. It cannot invent timestamps
  // or return a second picture with an already consumed identity.
  auto &pending = state(ctx).pending;
  if (pending.size() >= 128) pending.pop_front();
  pending.push_back(*frame);
  return 0;
} catch (...) {
  return -1;
}

// Once the stream header, activation, length and outstanding frame identity
// match, the decoder reply can be copied directly to the caller's buffer.
struct Picture {
  uint8_t *pixels;
  size_t size;
  StreamingFrameMeta *frame = nullptr;
  Video *decoder = nullptr;
  int32_t received = 0;

  static bool copy(void *target, const uint8_t *data, size_t length) try {
    auto &picture = *static_cast<Picture *>(target);
    if (!length) return true;
    Reader r(data, length);
    if (picture.decoder) {
      auto &pending = picture.decoder->pending;
      StreamingFrameMeta result;
      if (!r.read(result) || r.left() != picture.size) return false;
      const auto found = std::find_if(pending.begin(), pending.end(),
          [&](const StreamingFrameMeta &sent) { return !memcmp(&sent, &result, sizeof(result)); });
      if (found == pending.end()) return false;
      *picture.frame = *found;
      pending.erase(found);
    }
    if (r.left() != picture.size) return false;
    memcpy(picture.pixels, r.take(picture.size), picture.size);
    picture.received = 1;
    return true;
  } catch (...) {
    return false;
  }
};

int32_t receive(void *ctx, uint8_t *pixels, size_t size, StreamingFrameMeta *frame) try {
  auto &s = state(ctx);
  if (!frame || !pixels || size != s.bytes) return -1;
  const auto capacity = uint32_t(size);
  Picture target{pixels, size, frame, &s};
  return transfer(ctx, Receive, {}, {&capacity, sizeof(capacity)}, &target, Picture::copy,
                  sizeof(*frame) + size) ? target.received : -1;
} catch (...) {
  return -1;
}

int32_t present(void *ctx, const uint8_t *pixels, size_t size, const StreamingFrameMeta *frame,
                uint64_t id, uint32_t overlay) try {
  auto &s = state(ctx);
  if (!pixels || !frame || size != s.bytes || overlay > 1) return -1;
  Bytes in, out;
  in.reserve(sizeof(StreamingRenderFrameV1) + 12);
  append(in, id);
  append(in, overlay);
  append(in, *frame);
  if (static_cast<Host *>(ctx)->capabilities & STREAMING_RENDER_DECODE_OUTPUT)
    append(in, reinterpret_cast<const StreamingRenderFrameV1 *>(frame)->decoder_output_us);
  const size_t expected = drawing::pixels(s.width, s.height);
  if (static_cast<Host *>(ctx)->capabilities & STREAMING_RENDER_RGBA) {
    const auto &target = *reinterpret_cast<const StreamingRenderPixelsV1 *>(frame);
    if (!expected || !target.rgba || target.bytes != expected || target.stride != 4 * s.width)
      return -1;
    Picture output{target.rgba, expected};
    if (!transfer(ctx, Present, {in.data(), in.size()}, {pixels, size},
                  &output, Picture::copy, expected)) return -1;
    return output.received ? 0 : 1;
  }
  if (!s.window || !expected ||
      !transfer(ctx, Present, {in.data(), in.size()}, {pixels, size}, out, expected)) return -1;
  if (out.empty()) return 1; // explicitly skipped
  if (out.size() != expected) return -1;
  // Only the viewer can update the real window. Reacquire its surface on
  // every pass because a resize can invalidate it between two submissions.
  SDL_Surface *dest = SDL_GetWindowSurface(s.window);
  if (!dest || dest->w <= 0 || dest->h <= 0) return -1;
  std::unique_ptr<SDL_Surface, decltype(&SDL_FreeSurface)> image(
      SDL_CreateRGBSurfaceWithFormatFrom(out.data(), int(s.width), int(s.height), 32,
                                         int(s.width * 4), SDL_PIXELFORMAT_RGBA32),
      SDL_FreeSurface);
  if (!image || SDL_SetSurfaceBlendMode(image.get(), SDL_BLENDMODE_NONE) != 0 ||
      SDL_BlitScaled(image.get(), nullptr, dest, nullptr) != 0 ||
      SDL_UpdateWindowSurface(s.window) != 0) return -1;
  return 0;
} catch (...) {
  return -1;
}

void viewport(void *ctx, StreamingViewportV1 *area) try {
  if (!area) return;
  Bytes in, out;
  append(in, *area);
  *area = {};
  if (call(ctx, GetViewport, in, out, sizeof(*area)) && out.size() == sizeof(*area))
    Reader(out).read(*area); // the runtime validates both rectangles
} catch (...) {
  if (area) *area = {};
}

int32_t schedule(void *ctx, const StreamingFrameMeta *frame, uint32_t interval,
                 uint32_t *offsets, uint32_t capacity) try {
  if (!frame || capacity > max_slots || (capacity && !offsets)) return -1;
  Bytes in, out;
  append(in, *frame);
  append(in, interval);
  append(in, capacity);
  if (!call(ctx, Schedule, in, out, capacity * sizeof(*offsets)) ||
      out.size() % sizeof(*offsets)) return -1;
  Reader r(out);
  uint32_t prior = 0;
  int32_t n = 0;
  while (r.left()) {
    uint32_t next;
    if (!r.read(next) || next <= prior || next >= interval) return -1;
    offsets[n++] = prior = next;
  }
  return n;
} catch (...) {
  return -1;
}

bool generated(void *target, const uint8_t *data, size_t length) {
  if (!length) return true; // declined
  auto &picture = *static_cast<Picture *>(target);
  if (length == 1) {
    if (data[0] != duplicate) return false;
  } else if (!planes::apply(picture.pixels, picture.size, data, length)) return false;
  picture.received = 1;
  return true;
}

int32_t extra(void *ctx, uint8_t *pixels, size_t size, const StreamingFrameMeta *frame,
              uint64_t now, uint32_t index) try {
  if (!pixels || !frame || size != state(ctx).bytes || index >= max_slots) return -1;
  Bytes in;
  in.reserve(sizeof(*frame) + 12);
  append(in, *frame);
  append(in, now);
  append(in, index);
  Picture target{pixels, size};
  return transfer(ctx, Extra, {in.data(), in.size()}, {pixels, size}, &target,
                  generated, size) ? target.received : -1;
} catch (...) {
  return -1;
}

void submitted(void *ctx, uint32_t generated, uint32_t accepted) try {
  Bytes in, out;
  append(in, generated);
  append(in, accepted);
  call(ctx, Submitted, in, out, 0);
} catch (...) {}

int32_t redraw(void *ctx, uint64_t now) try {
  Bytes in, out;
  append(in, now);
  int32_t status;
  if (!call(ctx, Redraw, in, out, sizeof(status)) || out.size() != sizeof(status) ||
      !Reader(out).read(status) || (status != 0 && status != 1)) return -1;
  return status;
} catch (...) {
  return -1;
}

// The presenter borrows one stable copy until its next read. Request the
// newest sample on a separate thread with one coalescing input slot. Neither
// a slow camera nor a stuck worker can stall the presenter's source poll.
struct Source {
  struct Image {
    Bytes bytes;
    uint64_t id = 0;
    uint32_t width = 0, height = 0, format = 0;
  };
  struct Incoming {
    uint64_t id;
    bool cached, unchanged = false;
    Image image{};

    static bool copy(void *ctx, const uint8_t *data, size_t length) try {
      auto &next = *static_cast<Incoming *>(ctx);
      if (!length) return true; // explicit withdrawal
      Reader r(data, length);
      auto &v = next.image;
      if (!r.read(v.id)) return false;
      if (!r.left()) {
        next.unchanged = true;
        return next.cached && next.id == v.id;
      }
      if (!r.read(v.width) || !r.read(v.height) || !r.read(v.format) ||
          !source_format(v.format) || !r.left() || r.left() != drawing::pixels(v.width, v.height))
        return false;
      const auto bytes = r.left();
      const auto *first = r.take(bytes);
      v.bytes.assign(first, first + bytes);
      return true;
    } catch (...) {
      return false;
    }
  };
  std::mutex mutex;
  std::condition_variable wake;
  bool stopping = false, pending = false, failed = false, updated = false;
  uint64_t now = 0, generation = 0;
  Image current, ready;
  std::thread thread;

  explicit Source(Host *h) : thread([this, h] { pump(h); }) {}
  ~Source() {
    {
      std::lock_guard guard(mutex);
      stopping = true;
      wake.notify_one();
    }
    thread.join();
  }

  void pump(Host *h) noexcept {
    try {
      std::unique_lock lock(mutex);
      Bytes in;
      for (;;) {
        wake.wait(lock, [&] { return stopping || pending; });
        if (stopping) return;
        const auto epoch = generation;
        const auto when = now;
        // Only ask to reuse a picture that this instance still has. A
        // reset, withdrawal or replacement cannot resurrect an old ID.
        const auto &previous = updated ? ready : current;
        Incoming next{previous.id, !previous.bytes.empty()};
        const auto width = previous.width, height = previous.height, format = previous.format;
        pending = false;
        lock.unlock();
        in.clear();
        append(in, when);
        if (next.cached) {
          append(in, next.id);
          append(in, width);
          append(in, height);
          append(in, format);
        }
        const bool ok = transfer(h, GetSource, {}, {in.data(), in.size()}, &next,
                                 Incoming::copy, LIMIT);
        lock.lock();
        if (!ok) {
          failed = true;
          return;
        }
        if (epoch == generation && !next.unchanged) {
          std::swap(ready, next.image);
          updated = true;
        }
        // Release the superseded allocation without holding the presenter lock.
        lock.unlock();
        next.image = {};
        lock.lock();
      }
    } catch (...) {
      std::lock_guard guard(mutex);
      failed = true;
    }
  }

  void clear() {
    std::lock_guard guard(mutex);
    ++generation;
    pending = updated = false;
    current = ready = {};
  }
};

int32_t source(void *ctx, uint64_t now, StreamingSourceImageV1 *image) try {
  if (!image || image->size < sizeof(*image)) return -1;
  auto &h = *static_cast<Host *>(ctx);
  if (!streaming_external_active(h.channel)) return -1;
  auto &s = *static_cast<Source *>(h.extra);
  {
    std::unique_lock lock(s.mutex, std::try_to_lock);
    if (lock) {
      if (s.failed) return -1;
      if (s.updated) {
        std::swap(s.current, s.ready);
        s.ready.bytes.clear();
        s.updated = false;
      }
      s.now = now;
      s.pending = true;
      s.wake.notify_one();
    }
  }
  const auto &v = s.current; // only this owner thread can change the borrowed image
  if (v.bytes.empty()) return 0;
  *image = {sizeof(*image), v.width, v.height, v.format, v.width * 4,
            v.bytes.data(), nullptr, v.id};
  return 1;
} catch (...) {
  return -1;
}
} // namespace

bool table(StreamingMediaV1 *api, uint64_t callbacks) {
  const auto caps = api->capabilities;
  if (!strcmp(api->contract, "video-repair/1")) {
#ifdef __APPLE__
    return false;
#else
    if (!repair::policy(caps) || callbacks != bit(Repair)) return false;
    api->size = sizeof(StreamingRepairMediaV1);
    reinterpret_cast<StreamingRepairMediaV1 *>(api)->repair = repair::render;
#endif
  } else if (!strcmp(api->contract, "video-decode/1")) {
    if (caps == STREAMING_DECODE_POLICY && callbacks == bit(ChooseDecoder)) {
      api->size = sizeof(StreamingDecodePolicyV1);
      api->reset = nullptr;
      reinterpret_cast<StreamingDecodePolicyV1 *>(api)->choose = choose_decoder;
      return true;
    }
    if (caps || callbacks != (bit(Send) | bit(Receive))) return false;
    api->send = send;
    api->receive = receive;
  } else if (!strcmp(api->contract, "video-render/1")) {
    if ((caps & ~(STREAMING_RENDER_DECODE_OUTPUT | STREAMING_RENDER_RGBA)) ||
        callbacks != bit(Present)) return false;
    api->submit = present;
  } else if (!strcmp(api->contract, "video-source/1")) {
    if (caps || callbacks != bit(GetSource)) return false;
    api->size = sizeof(StreamingSourceMediaV1);
    reinterpret_cast<StreamingSourceMediaV1 *>(api)->read = source;
  } else if (!strcmp(api->contract, "video-filter/1")) {
    if (!layer_mask(callbacks, caps)) return false;
    if (caps == STREAMING_ROLE_V2) {
      auto &t = *reinterpret_cast<StreamingVideoLayerV2 *>(api);
      api->size = sizeof(t);
      if (callbacks & bit(GetViewport)) t.viewport = viewport;
      if (callbacks & bit(Schedule)) t.schedule = schedule;
      if (callbacks & bit(Extra)) t.extra = extra;
      if (callbacks & bit(Submitted)) t.submitted = submitted;
      if (callbacks & bit(Redraw)) t.redraw = redraw;
    }
  } else return false;
  return true;
}

static FilterPair same_core() {
#ifdef __linux__
  const int cpu = sched_getcpu();
  cpu_set_t allowed{};
  if (cpu < 0 || cpu >= CPU_SETSIZE || sched_getaffinity(0, sizeof(allowed), &allowed) ||
      CPU_COUNT(&allowed) < 4 || CPU_COUNT(&allowed) != sysconf(_SC_NPROCESSORS_ONLN)) return {};
  char path[128];
  std::snprintf(path, sizeof(path), "/sys/devices/system/cpu/cpu%d/topology/thread_siblings_list", cpu);
  auto *file = std::fopen(path, "re");
  if (!file) return {};
  unsigned a = 0, b = 0;
  char separator = 0, end = 0;
  const int n = std::fscanf(file, "%u%c%u%c", &a, &separator, &b, &end);
  std::fclose(file);
  if (n == 4 && end == '\n' && (separator == ',' || (separator == '-' && b == a + 1)) &&
      a < b && b < CPU_SETSIZE && (unsigned(cpu) == a || unsigned(cpu) == b) &&
      CPU_ISSET(a, &allowed) && CPU_ISSET(b, &allowed)) return {a, b};
#endif
  return {};
}

int stage_filter(Host &host, const uint8_t *pixels, size_t size, FilterLocality &locality) {
  if (host.contract != "video-filter/1" || !host.extra || size < (256u << 10) || size > LIMIT) return 0;
  auto &s = state(&host);
  if (size != s.bytes || !streaming_external_active(host.channel)) return 0;
  if (!s.attempted) {
    s.attempted = true;
    if (s.fps >= 100 && size >= (2u << 20) && streaming_draw_authorized(host.channel))
      s.pair = same_core();
    const int ready = offer_pixels(host, s.input, size, s.pair);
    if (ready != 1) return ready;
    std::fprintf(stderr, "[filter] shared read-only input (%zu bytes)\n", size);
  }
  if (!s.input.data || s.input.size != size) return 0;
  locality.enter(s.pair);
  memcpy(s.input.data, pixels, size);
  return 1;
}

bool open(Host &h, const StreamingOpenV1 &info) {
  const auto bytes = frame_bytes(info);
  if (!bytes) return false;
  if (h.contract == "video-repair/1") {
#ifdef __APPLE__
    return false;
#else
    h.extra = streaming_repair_policy_open(&info, &h, repair::plan);
    return h.extra != nullptr;
#endif
  } else if (h.contract == "video-source/1") {
    h.extra = new Source(&h);
  } else {
    auto *window = static_cast<SDL_Window *>(info.window);
    const bool legacy = h.contract == "video-render/1" && !(h.capabilities & STREAMING_RENDER_RGBA);
    if (legacy != (window != nullptr)) return false;
    if (window)
      SDL_Log("[plugins] isolated video renderer uses a private software SDL surface and RGBA copy");
    h.extra = new Video{bytes, info.width, info.height, window, {}, {}, info.fps};
  }
  return true;
}

void reset(Host &h) {
#ifndef __APPLE__
  if (h.contract == "video-repair/1") streaming_repair_broker()->reset(h.extra);
  else
#endif
  if (h.contract == "video-source/1") static_cast<Source *>(h.extra)->clear();
  else state(&h).pending.clear();
}

void close(Host &h) {
#ifndef __APPLE__
  if (h.contract == "video-repair/1") streaming_repair_broker()->close(h.extra);
  else
#endif
  if (h.contract == "video-source/1") delete static_cast<Source *>(h.extra);
  else delete static_cast<Video *>(h.extra);
  h.extra = nullptr;
}
} // namespace external::video
