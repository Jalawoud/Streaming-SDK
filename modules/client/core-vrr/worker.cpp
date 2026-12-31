// The embedded SDK worker and standalone tests use the same dispatcher.
// Only timing metadata enters the policy. It never owns a frame or a device.
#include "rpc.h"
#include "graph_rpc.h"
#include "legacy_stats.h"
#include "../legacy_settings.h"
#include "../pacing.h"
#include "../provider_settings.h"
#include "../support_provider.h"
#include "../provider_bindings.h"
#include <cstdio>
#include <cstdlib>
#include <new>
#include <cstring>
#include <vector>
#include <type_traits>
#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#include <string>
#include <fcntl.h>
#include <io.h>
#include "../repair_planning.h"
extern "C" int streaming_fsr_request(void *, const void *, size_t, void *, size_t);
#elif defined(__APPLE__)
#include <dlfcn.h>
#elif defined(__linux__)
#include <dlfcn.h>
#include "playout_rpc.h"
#include "playout_worker.h"

// Some Linux policies use SDL's current backend to defer to Wayland. Expose
// just the host-selected driver name, without importing SDL or a display.
static uint32_t driver;
extern "C" const char *SDL_GetCurrentVideoDriver() {
  return driver == 1 ? "x11" : driver == 2 ? "wayland" : nullptr;
}
#endif

// The vendored PacedFrame deleter references FFmpeg even for timestamp-only
// frames. Refuse any accidental future transfer of a decoder-owned frame.
struct AVFrame;
extern "C" void av_frame_free(AVFrame **frame) {
  if (frame && *frame) std::abort();
}

extern "C" const StreamingPacingV1 *streaming_get_pacing_v1();
extern "C" int streaming_configure_pacing_v1(const StreamingSettingV1 *);

namespace {
using namespace VrrRpc;
static_assert(MaxPoints == Overlay::TimingGraphHistory::SnapshotPoints);

// The presenter's clock stays in the viewer. The worker can only consult
// the one correlation provided for the current commit or statistics call.
Clock correlation{};
int read_clock(uint64_t, StreamingCaptureClock *out) {
  *out = correlation.sample;
  return correlation.valid != 0;
}

// Only a dedicated worker with a staged package can use this entry point.
// Neither descriptors nor command-line paths select what the worker opens.
#ifdef _WIN32
using Module = HMODULE;
Module load_package() {
  wchar_t path[32768];
  DWORD len = GetModuleFileNameW(nullptr, path, sizeof(path) / sizeof(*path));
  if (!len || len == sizeof(path) / sizeof(*path)) return nullptr;
  std::wstring image(path, len);
  const auto slash = image.find_last_of(L"\\/");
  if (slash == std::wstring::npos) return nullptr;
  const auto library = image.substr(0, slash + 1) + L"core-plugins\\provider.dll";
  return LoadLibraryExW(library.c_str(), nullptr,
      LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
}
template<class T> T exact_symbol(Module module, const char *name) {
  return reinterpret_cast<T>(GetProcAddress(module, name));
}
#else
using Module = void *;
Module load_package() {
#ifdef __APPLE__
  return dlopen("@executable_path/../Frameworks/provider.dylib", RTLD_NOW | RTLD_LOCAL);
#else
  return dlopen("/core-plugins/provider.so", RTLD_NOW | RTLD_LOCAL);
#endif
}
template<class T> T exact_symbol(Module module, const char *name) {
  return reinterpret_cast<T>(dlsym(module, name));
}
#endif

struct Worker {
  StreamingPacingDisplayFnV1 display = nullptr;
  const unsigned char *input = nullptr;
  void *output = nullptr;
  uint32_t interval = 0;
  StreamingPacingDetailV1 latest{};
  legacy_timing::Read legacy_stats = nullptr;
  external::PublishedSettings published;
  std::vector<std::pair<std::string, std::string>> configured;

  template<class Input, class Output, class Handler>
  bool transact(Header h, Handler handle) {
    static_assert(std::is_trivially_copyable_v<Input> && std::is_trivially_copyable_v<Output>);
    Input in{};
    if (h.request != sizeof(in) || h.response != sizeof(Output)) return false;
    std::memcpy(&in, input, sizeof(in));
    Packet<Output> answer{h, {}};
    if (!handle(in, answer.value)) return false;
    answer.header.interval = interval;
    static_assert(sizeof(answer) == sizeof(h) + sizeof(Output));
    std::memcpy(output, &answer, sizeof(answer));
    return true;
  }

  const StreamingPacingV1 *api = streaming_get_pacing_v1();
  // The private process owns this module for its entire lifetime. Even
  // constructors and the first table query run after SDK confinement.
  Module package = nullptr;
  // Before standalone v1 tables, timing wrappers implemented only the
  // plan and its associated notifications. Their continuation is always
  // the compiled stock clock in THIS worker, never a host or peer pointer.
  StreamingSupportV1 support = nullptr;
  StreamingSupportedV1 stock{};
  const StreamingPacingV1 *wrapper = nullptr;
  Policy *outer = nullptr;
  StreamingConfigurePacingV1 configure = nullptr;
  StreamingPacingAdjustmentPlanV1 adjustment = nullptr;
  bool bound = false;
#ifdef __linux__
  PlayoutApi playout;
  void (*update_view)(const StreamingPacingDisplayV1 *) = nullptr;

  void set_view(const StreamingPacingDisplayV1 *value) {
    if (!update_view) return;
    update_view(value);
    // The marker signals availability. Never export a display address,
    // runtime directory, PID or host Xauthority into this worker.
    if (value && (value->flags & STREAMING_DISPLAY_GAMESCOPE)) {
      if (!std::getenv("GAMESCOPE_WAYLAND_DISPLAY"))
        setenv("GAMESCOPE_WAYLAND_DISPLAY", "isolated", 1);
    } else {
      unsetenv("GAMESCOPE_WAYLAND_DISPLAY");
    }
  }
#endif
  bool load() {
#ifdef __linux__
    // The SDK stages this optional compatibility library by fixed name
    // only for the private timing process. Its SONAME satisfies both
    // DT_NEEDED imports and explicit dlopen calls from older policies.
    if (auto view = dlopen("/core-plugins/libxcb.so.1", RTLD_NOW | RTLD_LOCAL))
      update_view = exact_symbol<decltype(update_view)>(view, "streaming_update_display_view");
#endif
    package = load_package();
    if (!package) return false;
    auto get = exact_symbol<StreamingGetPacingV1>(package, "streaming_get_pacing_v1");
    const bool legacy = !get;
    if (legacy) get = exact_symbol<StreamingGetPacingV1>(package, "m7_get_pacing_v1");
    display = exact_symbol<StreamingPacingDisplayFnV1>(package, "streaming_pacing_display_v1");
    adjustment = exact_symbol<StreamingPacingAdjustmentPlanV1>(package, "streaming_pacing_adjustment_v1");
    api = get ? get() : nullptr;
    if (legacy && get && !streaming_pacing_compatible(api)) {
      support = exact_symbol<StreamingSupportV1>(package, "m7_support_v1");
      if (!support || !api || api->version != 1 ||
          api->size < offsetof(StreamingPacingV1, capture_stats_with_window) ||
          !api->open || !api->close || !api->reset || !api->plan ||
          !api->prepared || !api->commit || !api->snapshot ||
          !streaming_pacing_has_proposal(api)) return false;
      wrapper = api;
      api = streaming_get_pacing_v1();
    }
    if (!streaming_pacing_compatible(api)) return adjustment != nullptr;
    // A legacy export is optional. Never replace a native callback, and
    // never load another package to find the timing provider's state.
    if (!streaming_pacing_has_detail(api))
      legacy_stats = exact_symbol<legacy_timing::Read>(package, "tsuki_timestamp_stats_v2");
    if (!streaming_pacing_has_apply_setting(api))
      published.lookup = exact_symbol<external::PublishedSettings::Export>(package, "tsuki_live_v1");
    configure = exact_symbol<StreamingConfigurePacingV1>(package, legacy ? "m7_configure_pacing_v1" : "streaming_configure_pacing_v1");
#ifdef __linux__
    playout = {
      exact_symbol<decltype(playout.deadline)>(package, legacy ? "m7_vrr_deadline_v1" : "streaming_vrr_deadline_v1"),
      exact_symbol<decltype(playout.cursor)>(package, legacy ? "m7_vrr_playout_v1" : "streaming_vrr_playout_v1"),
      exact_symbol<decltype(playout.fifo)>(package, legacy ? "m7_vrr_playout_v2" : "streaming_vrr_playout_v2"),
      exact_symbol<decltype(playout.buffered)>(package, legacy ? "m7_vrr_playout_v3" : "streaming_vrr_playout_v3"),
      exact_symbol<decltype(playout.adaptive)>(package, legacy ? "m7_vrr_playout_v4" : "streaming_vrr_playout_v4"),
      exact_symbol<decltype(playout.predictive)>(package, legacy ? "m7_vrr_playout_v5" : "streaming_vrr_playout_v5"),
      exact_symbol<decltype(playout.at_age)>(package, legacy ? "m7_vrr_playout_v6" : "streaming_vrr_playout_v6"),
      exact_symbol<decltype(playout.smooth)>(package, legacy ? "m7_vrr_playout_v6_smooth" : "streaming_vrr_playout_v6_smooth"),
    };
#endif
    return true;
  }

  Ack capabilities() const {
    Ack result = 0;
    if (display) result |= DisplayAvailable;
#ifdef __linux__
    else if (update_view) result |= DisplayView;
#endif
    if (configure) result |= Configure;
    if (streaming_pacing_has_capture_window(api)) result |= Window;
    if (streaming_pacing_has_proposal(api)) result |= Proposal;
    if (streaming_pacing_has_recovery(api)) result |= Recovery;
    if (streaming_pacing_has_repaint_stats(api)) result |= Repaint;
    if (streaming_pacing_has_comparison(api)) result |= Comparison;
    if (api->size >= offsetof(StreamingPacingV1, effective_plan) + sizeof(api->effective_plan)
        && api->effective_plan) result |= Effective;
    if (api->size >= offsetof(StreamingPacingV1, score) + sizeof(api->score)
        && api->score) result |= ScoreAvailable;
    if (streaming_pacing_has_timed_ready(api)) result |= TimedReady;
    if (streaming_pacing_has_intended_interval(api)) result |= Interval;
    if (streaming_pacing_has_timed_slot(api)) result |= TimedSlot;
    if (streaming_pacing_has_detail(api) || legacy_stats) result |= Detail;
    if (streaming_pacing_has_apply_setting(api)) result |= LiveSetting;
    if (published.lookup) result |= PublishedSettings;
#ifdef __linux__
    if (playout.complete()) result |= Playout;
#endif
    return result;
  }

  Policy *policy = nullptr;
  Ack width = 2;
  const void *picture = nullptr;

  void close() {
    if (outer) wrapper->close(outer);
    outer = nullptr;
    stock = {};
    if (policy) api->close(policy);
#ifdef __linux__
    set_view(nullptr);
#endif
    policy = nullptr;
    latest = {};
    picture = nullptr;
    correlation = {};
  }
  ~Worker() { close(); }

  void snapshot(uint64_t now, Counters &out, char *text = nullptr, size_t size = 0,
                bool want_score = false) {
    if (outer) wrapper->snapshot(outer, now, &out.stats, text, size);
    else api->snapshot(policy, now, &out.stats, text, size);
    StreamingPolicyStats effective{};
    effective.applied_us = UINT64_MAX;
    streaming_pacing_effective_plan(api, policy, &effective);
    out.hud.applied = effective.applied_us;
    out.hud.extra = effective.extra_us;
    // Adaptive snapshots have already advanced the score window to now.
    // Do not advance it speculatively on fixed-refresh or inactive paths.
    if (want_score || (out.stats.active && out.stats.goal_ppm))
      out.hud.score.valid = streaming_pacing_score(api, policy, now, &out.hud.score.stats);
    out.hud.repaint.score_valid = UINT32_MAX;
    if (streaming_pacing_has_repaint_stats(api)) api->repaint_stats(policy, &out.hud.repaint);
  }

  void capture(uint64_t now, const Clock &clock, bool window, Captured &out) {
    correlation = clock;
    // Independent packages can implement separate plain and windowed
    // statistics. Never substitute the optional tail for a plain read.
    if ((window || !package) && streaming_pacing_has_capture_window(api))
      out.valid = api->capture_stats_with_window(policy, now, &out.stats, window ? &out.window : nullptr);
    else
      api->capture_stats(policy, now, &out.stats);
  }

  void plan(const StreamingFrameMeta &frame, uint64_t decoded, uint64_t now,
            const StreamingTimingProposalV1 *proposal, Deadline &out) {
    const auto *planner = outer ? wrapper : api;
    Policy *context = outer ? outer : policy;
    if (streaming_pacing_has_proposal(planner) && (proposal || !package))
      out.target = planner->plan_with_proposal(context, &frame, decoded, now, &out.latch, proposal);
    else
      out.target = planner->plan(context, &frame, decoded, now, &out.latch);
    if (streaming_pacing_has_timed_slot(api)) out.slot = api->timed_slot(policy);
    // ml_pace_can_recover inspects a private stock Policy. A package owns
    // its own opaque handle, even when its open wraps the stock policy.
    out.can_recover = package ? streaming_pacing_has_recovery(api) : ml_pace_can_recover(policy);
  }

  bool dispatch(Header h, [[maybe_unused]] void *repair = nullptr) {
    if (h.version != Version) return false;
    if (h.op == Op::ApiBindings) {
      if (!package || policy || bound || h.pending || h.response != sizeof(Ack) ||
          h.request < 16 || h.request > MaxApiBindings + sizeof(uint64_t)) return false;
      bound = external::apis::bind_image("video-pacing/1", input, h.request,
          exact_symbol<StreamingGetApiV1>(package, "streaming_get_api_v1"),
          exact_symbol<StreamingBindApisV1>(package, "streaming_bind_apis_v1"));
      Packet<Ack> reply{h, Ack(bound)};
      std::memcpy(output, &reply, sizeof(reply));
      return true;
    }
    if (h.op == Op::Adjustment) {
      if (policy || !package || !adjustment) return false;
      return transact<AdjustmentRequest, StreamingPacingAdjustmentV1>(h,
          [this](const AdjustmentRequest &in, StreamingPacingAdjustmentV1 &out) {
        if (!in.id[0] || in.id[64] || in.version[128] || in.settings.count > 32) return false;
        StreamingSettingV1 fields[33]{};
        for (uint32_t i = 0; i < in.settings.count; ++i) {
          const auto &field = in.settings.entries[i];
          if (!field.key[0] || field.key[64] || field.value[128]) return false;
          fields[i] = {field.key, field.value};
        }
        if (adjustment(in.id, in.version[0] ? in.version : nullptr, fields, &out) != 1)
          out = {};
        return true;
      });
    }
    if (package && !streaming_pacing_compatible(api)) return false;
#ifdef __linux__
    // Old policies check Gamescope at open. Only the private property
    // reader can accept a snapshot before there is a policy object.
    if (h.op == Op::DisplayState && update_view && !display) {
      return transact<StreamingPacingDisplayV1, Ack>(h, [this](const auto &in, Ack &) {
        if (in.size != sizeof(in)) return false;
        set_view(&in);
        return true;
      });
    }
#endif
    switch (h.op) {
      case Op::Hello:
        return transact<Ack, Ack>(h, [this](Ack version, Ack &out) {
          if (version != Version || !streaming_pacing_compatible(api) || (!package && !streaming_pacing_has_timed_slot(api)))
            return false;
          out = Version;
          return true;
        });
      case Op::Capabilities:
        return transact<Ack, Ack>(h, [this](Ack, Ack &out) {
          if (!package) return false;
          out = capabilities();
          return true;
        });
      case Op::Published:
        return transact<Publication, Ack>(h, [this](const auto &in, Ack &out) {
          if (!package || policy || !published.lookup || !in.id[0] || in.id[64] ||
              in.reserved[0] || in.reserved[1] || in.reserved[2]) return false;
          out = published.open(in.id, configured);
          return true;
        });
      case Op::ApplySetting:
        return transact<PluginSettings::Entry, Ack>(h, [this](const PluginSettings::Entry &field, Ack &out) {
          if (!package || !policy || !field.key[0] || field.key[64] || field.value[128]) return false;
          if (streaming_pacing_has_apply_setting(api))
            out = api->apply_setting(policy, field.key, field.value) == 1;
          else if (published.lookup)
            out = published.set(field.key, field.value);
          else return false;
          return true;
        });
      case Op::PluginSettings:
        return transact<PluginSettings, Ack>(h, [this](const PluginSettings &in, Ack &out) {
          if (policy || !configure || in.count > 32) return false;
          StreamingSettingV1 fields[33]{};
          for (unsigned i = 0; i < in.count; ++i) {
            const auto &field = in.entries[i];
            if (!field.key[0] || field.key[64] || field.value[128]) return false;
            fields[i] = {field.key, field.value};
          }
          out = configure(fields) == 0;
          if (published.lookup) {
            published.close();
            configured.clear();
            if (out) for (unsigned i = 0; i < in.count; ++i)
              configured.emplace_back(in.entries[i].key, in.entries[i].value);
          }
          return true;
        });
      case Op::Configure:
        return transact<Ack, Ack>(h, [this](Ack pixels, Ack &out) {
          if (pixels < 1 || pixels > 4) return false;
          width = pixels;
          out = 1;
          return true;
        });
      case Op::Open:
        return transact<Open, Ack>(h, [this](const Open &in, Ack &out) {
          if (policy) return false;
          // The native controller reads thread-local configuration during
          // open. Reapply this channel's setting even after a previous close.
          char value[] = {char('0' + width), 0};
          StreamingSettingV1 settings[] = {{"graph_line_width", value}, {}};
          if (!package && streaming_configure_pacing_v1(settings)) return false;
#ifdef __linux__
          driver = in.video_driver;
#endif
          policy = api->open(in.fps, in.refresh, in.adaptive, in.scheduled, in.vsync, in.options,
                             in.configured ? in.settings : nullptr);
#ifdef __linux__
          if (!policy) set_view(nullptr);
#endif
          if (policy && wrapper) {
            stock = {sizeof(stock), "core.vrr", "video-pacing/1", nullptr, api, policy};
            // A declined continuation (e.g. Wayland) retains stock policy.
            if (!support(stock.contract, &stock, 1))
              outer = wrapper->open(in.fps, in.refresh, in.adaptive, in.scheduled, in.vsync,
                                    in.options, in.configured ? in.settings : nullptr);
          }
          out = policy != nullptr;
          return true;
        });
#ifdef __linux__
      case Op::Playout:
        return transact<PlayoutRequest, PlayoutReply>(h, [this](const auto &in, auto &out) {
          return dispatch_playout(playout, in, out);
        });
#endif
      default:
        if (!policy) return false;
    }
    switch (h.op) {
      case Op::Close:
        return transact<Ack, Ack>(h, [this](Ack, Ack &) { close(); return true; });
      case Op::Reset:
        return transact<Ack, Ack>(h, [this](Ack, Ack &) {
          latest = {};
          api->reset(policy);
          if (outer) wrapper->reset(outer);
          return true;
        });
      case Op::PlanDetail:
        if (!package || (!streaming_pacing_has_detail(api) && !legacy_stats)) return false;
        return transact<Plan, DetailDeadline>(h, [this](const Plan &in, DetailDeadline &out) {
          out.detail = latest;
          latest = {};
          plan(in.frame, in.decoded, in.now, in.proposal.size ? &in.proposal : nullptr, out.deadline);
          return true;
        });
      case Op::Plan:
        return transact<Plan, Deadline>(h, [this](const Plan &in, Deadline &out) {
          plan(in.frame, in.decoded, in.now, in.proposal.size ? &in.proposal : nullptr, out);
          return true;
        });
#ifdef _WIN32
      case Op::PlanRepair:
        return transact<RepairPlan, RepairDeadline>(h, [this, repair](const RepairPlan &in, RepairDeadline &out) {
          if (!repair || !in.repair.serial) return false;
          auto &d = out.repair;
          // A declined repair still needs exactly one ordinary VRR plan.
          const int ok = streaming_fsr_request(repair, &in.repair, sizeof(in.repair), &d, sizeof(d));
          if (!ok) d = {};
          const auto proposal = streaming_repair_proposal(ok ? !!(d.flags & RUN_REPAIR) : -1,
              d.phase, in.now, in.refresh, d.target, d.period);
          plan(in.frame, in.decoded, in.now, proposal.flags ? &proposal : nullptr, out.deadline);
          return true;
        });
#endif
      case Op::Prepared:
        return transact<Times, Ack>(h, [this](Times t, Ack &) {
          if (outer) wrapper->prepared(outer, t.a, t.b);
          else api->prepared(policy, t.a, t.b);
          return true;
        });
      case Op::Commit:
        return transact<Commit, Ack>(h, [this](const Commit &in, Ack &) {
          correlation = in.clock;
          if (outer) wrapper->commit(outer, in.id, in.submitted, in.success, in.latch, in.scheduled);
          else api->commit(policy, in.id, in.submitted, in.success, in.latch, in.scheduled);
          latest = {};
          if (package && in.success) {
            if (legacy_stats) latest = legacy_timing::detail(legacy_stats(), in.id, in.submitted);
            else if (streaming_pacing_has_detail(api) && api->detail(policy, &latest) != 1) latest = {};
          }
          const auto us = streaming_pacing_has_intended_interval(api) ? api->intended_interval(policy) : 0;
          interval = us <= 1000000 ? uint32_t(us) : 0;
          return true;
        });
      case Op::Feedback:
        return transact<Feedback, Ack>(h, [this](Feedback in, Ack &) {
          if (outer && wrapper->feedback) wrapper->feedback(outer, in.id, in.qpc, in.refresh, in.count, in.observed);
          else api->feedback(policy, in.id, in.qpc, in.refresh, in.count, in.observed);
          return true;
        });
      case Op::Displayed:
        return transact<Times, Ack>(h, [this](Times t, Ack &) {
          api->displayed(policy, t.a, t.b, t.c);
          return true;
        });
      case Op::Disjoint:
        return transact<Ack, Ack>(h, [this](Ack, Ack &) {
          if (outer && wrapper->disjoint) wrapper->disjoint(outer);
          else api->disjoint(policy);
          return true;
        });
      case Op::Reader:
        return transact<Ack, Ack>(h, [this](Ack enabled, Ack &) {
          if (outer && wrapper->capture_reader) wrapper->capture_reader(outer, enabled ? read_clock : nullptr);
          else api->capture_reader(policy, enabled ? read_clock : nullptr);
          return true;
        });
      case Op::Capture:
        return transact<Sample, Captured>(h, [this](const Sample &in, Captured &out) {
          capture(in.now, in.clock, in.window != 0, out);
          return true;
        });
#ifdef _WIN32
      case Op::Panel:
        return transact<PanelRequest, PanelReply>(h, [this](const PanelRequest &in, PanelReply &out) {
          if (in.formatted > 1 || in.graph > in.formatted) return false;
          auto &s = out.snapshot;
          if (in.formatted) snapshot(in.now, s.counters, s.text, sizeof(s.text), true);
          else snapshot(in.now, s.counters);
          capture(in.now, in.clock, in.formatted, out.capture);
          // The previous picture can still be in use on the HUD thread.
          // Never replace it on a timing poll or a text-only refresh.
          if (in.graph) {
            picture = api->capture_graph(policy, in.now);
            out.graph = picture != nullptr;
          }
          return true;
        });
#endif
      case Op::Counters:
        return transact<uint64_t, Counters>(h, [this](uint64_t now, Counters &out) {
          snapshot(now, out);
          return true;
        });
      case Op::Snapshot:
        return transact<uint64_t, Snapshot>(h, [this](uint64_t now, Snapshot &out) {
          snapshot(now, out.counters, out.text, sizeof(out.text));
          return true;
        });
      case Op::Points:
        return transact<History, Points>(h, [this](History in, Points &out) {
          if (in.capacity > MaxPoints) return false;
          out.count = api->points(policy, in.now, out.frames, unsigned(in.capacity));
          return out.count <= in.capacity;
        });
      case Op::Graph:
        return transact<uint64_t, Ack>(h, [this](uint64_t now, Ack &out) {
          picture = api->capture_graph(policy, now);
          out = picture != nullptr;
          return true;
        });
      case Op::Draw:
        return transact<Ack, GraphReply>(h, [this](Ack, GraphReply &out) {
          return capture_commands(api, picture, out);
        });
      case Op::DisplayState:
        if (!display) return false;
        return transact<StreamingPacingDisplayV1, Ack>(h, [this](const auto &in, Ack &) {
          if (in.size != sizeof(in)) return false;
          display(policy, &in);
          return true;
        });
      case Op::Service:
        if (package && !(capabilities() & Recovery)) return false;
        return transact<Times, Ack>(h, [this](Times t, Ack &) {
          api->gpu_service(policy, t.a, t.b, t.c);
          return true;
        });
      case Op::Horizon:
        if (package && !(capabilities() & Recovery)) return false;
        return transact<uint64_t, uint64_t>(h, [this](uint64_t now, uint64_t &out) {
          out = api->queue_horizon(policy, now);
          return true;
        });
      case Op::Repaint:
        if (package && !(capabilities() & Repaint)) return false;
        return transact<Ack, StreamingRepaintStats>(h, [this](Ack, StreamingRepaintStats &out) {
          out.score_valid = UINT32_MAX; // Unchanged means use the presenter's fallback.
          api->repaint_stats(policy, &out);
          return true;
        });
      case Op::Repair:
        if (package && !(capabilities() & Comparison)) return false;
        return transact<Ack, Ack>(h, [this](Ack, Ack &out) {
          out = api->repair_needed(policy);
          return true;
        });
      case Op::Effective:
        if (package && !(capabilities() & Effective)) return false;
        return transact<Ack, StreamingPolicyStats>(h, [this](Ack, StreamingPolicyStats &out) {
          out.applied_us = UINT64_MAX;
          api->effective_plan(policy, &out);
          return true;
        });
      case Op::Score:
        if (package && !(capabilities() & ScoreAvailable)) return false;
        return transact<uint64_t, Score>(h, [this](uint64_t now, Score &out) {
          out.valid = api->score(policy, now, &out.stats);
          return true;
        });
      case Op::Ready:
        if (package && !(capabilities() & TimedReady)) return false;
        return transact<Ready, Ack>(h, [this](const Ready &in, Ack &) {
          api->timed_ready(policy, in.id, in.decoded, in.ready, in.lead, in.observed);
          return true;
        });
      case Op::Interval:
        if (package && !(capabilities() & Interval)) return false;
        return transact<Ack, uint64_t>(h, [this](Ack, uint64_t &out) {
          // Called only to drain a pending commit. That callback already
          // sampled this interval. A second read can consume a later value.
          out = interval;
          return true;
        });
      default:
        return false;
    }
  }
};
}

// The presenter can prefix a query with earlier notifications. Replay
// them in order before producing the one reply the presenter actually needs.
extern "C" void *streaming_vrr_session() {
  return new (std::nothrow) Worker;
}
extern "C" void *streaming_vrr_external_session() {
  auto *worker = new (std::nothrow) Worker;
  if (worker && worker->load()) return worker;
  delete worker;
  return nullptr;
}
extern "C" void streaming_vrr_destroy(void *session) { delete static_cast<Worker *>(session); }
static int request(void *session, void *repair, const unsigned char *bytes, size_t len,
                   void *out, size_t capacity) {
  auto *w = static_cast<Worker *>(session);
  Header h{};
  if (!w || len < sizeof(h)) return 0;
  std::memcpy(&h, bytes, sizeof(h));
  if ((h.op == Op::PlanRepair) != (repair != nullptr) ||
      h.version != Version || h.interval || h.pending > MaxPending ||
      sizeof(h) + h.pending + h.request != len || sizeof(h) + h.response != capacity) return 0;
  w->interval = 0;
  const auto *p = bytes + sizeof(h);
  const auto *end = p + h.pending;
  while (p < end) {
    Header event{};
    if (size_t(end - p) < sizeof(event)) return 0;
    std::memcpy(&event, p, sizeof(event));
    p += sizeof(event);
    if (event.pending || event.interval || event.request > size_t(end - p) ||
        event.response != sizeof(Ack)) return 0;
    switch (event.op) {
      case Op::Prepared: case Op::Commit: case Op::Feedback: case Op::Displayed:
      case Op::Service: case Op::Ready: case Op::ApplySetting: case Op::DisplayState: break;
      default: return 0;
    }
    Packet<Ack> discarded{};
    w->input = p;
    w->output = &discarded;
    if (!w->dispatch(event)) return 0;
    p += event.request;
  }
  w->input = p;
  w->output = out;
  return w->dispatch(h, repair);
}

extern "C" int streaming_vrr_request(void *session, const unsigned char *bytes, size_t len,
                               void *out, size_t capacity) {
  return request(session, nullptr, bytes, len, out, capacity);
}
#ifdef _WIN32
extern "C" int streaming_vrr_plan_repair(void *session, void *repair, const unsigned char *bytes,
                                  size_t len, void *out, size_t capacity) {
  return repair && request(session, repair, bytes, len, out, capacity);
}
#endif

#ifndef STREAMING_EMBEDDED
int main() {
#ifdef _WIN32
  if (_setmode(_fileno(stdin), _O_BINARY) < 0 || _setmode(_fileno(stdout), _O_BINARY) < 0) return 1;
#endif
  Worker worker;
  Header header{};
  while (std::fread(&header, sizeof(header), 1, stdin) == 1) {
    if (header.pending > MaxPending || header.request > 4194304 || header.response > 4194304) return 1;
    std::vector<unsigned char> in(sizeof(header) + header.pending + header.request);
    std::vector<unsigned char> out(sizeof(header) + header.response);
    std::memcpy(in.data(), &header, sizeof(header));
    if (std::fread(in.data()+sizeof(header), in.size()-sizeof(header), 1, stdin) != 1 ||
        !streaming_vrr_request(&worker, in.data(), in.size(), out.data(), out.size()) ||
        std::fwrite(out.data(), out.size(), 1, stdout) != 1 || std::fflush(stdout)) return 1;
  }
  return std::feof(stdin) ? 0 : 1;
}
#endif
