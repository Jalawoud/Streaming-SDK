#pragma once
#include "../pacing_provider.h"
#include "../provider_settings.h"
#include <cstdint>
#ifdef _WIN32
#include "../core-repair/wire.h"
#endif

// Private, same-architecture wire format for this worker and its host proxy.
// The receiver chooses both lengths. No addresses, file handles, C++ objects,
// graphics resources or worker-supplied buffer sizes cross this boundary.
namespace VrrRpc {
constexpr uint32_t Version = 0x56525205;
constexpr size_t MaxPending = 1024;
constexpr size_t MaxApiBindings = 65536;
enum class Op : uint32_t {
  Hello, Configure, Open, Close, Reset, Plan, Prepared, Commit, Feedback,
  Displayed, Disjoint, Reader, Capture, Snapshot, Points, Graph, Draw,
  Service, Horizon, Repaint, Repair, Effective, Score, Ready, Interval,
  Counters, Playout, PlanRepair, Panel, Capabilities, PluginSettings,
  PlanDetail, ApplySetting, Adjustment, ApiBindings, DisplayState, Published,
};
struct Header {
  uint32_t version;
  Op op;
  uint32_t request, response;
  uint32_t pending;
  // Zero on requests. The reply can carry the interval sampled immediately
  // after the last commit in this batch, even if a plan followed it.
  uint32_t interval;
};
template<class T> struct Packet {
  Header header;
  T value;
};
using Ack = uint32_t;
// A standalone pacing library can implement just the original /1 table.
// The host retains only known callbacks, never a plugin address.
enum Capability : uint32_t {
  Window = 1, Proposal = 2, Recovery = 4, Repaint = 8, Comparison = 16,
  Effective = 32, ScoreAvailable = 64, TimedReady = 128, Interval = 256,
  TimedSlot = 512, Configure = 1024, Playout = 2048, Detail = 4096, LiveSetting = 8192,
  DisplayAvailable = 16384, DisplayView = 32768, PublishedSettings = 65536,
};
// Mirror the portable settings limit and UTF-8 byte bounds.
struct PluginSettings {
  uint32_t count;
  struct Entry { char key[65], value[129]; } entries[32];
};
struct Publication { char id[65]; uint8_t reserved[3]; };
struct AdjustmentRequest {
  char id[65], version[129];
  PluginSettings settings;
};
struct Open {
  int32_t fps, refresh, adaptive, scheduled, vsync, options, configured;
  int32_t settings[6];
  uint32_t video_driver; // 0 unknown, 1 X11, 2 Wayland. Never a display address.
};
struct Plan {
  StreamingFrameMeta frame;
  uint64_t decoded, now;
  StreamingTimingProposalV1 proposal;
};
struct Deadline { uint64_t target; int32_t latch, can_recover; uint64_t slot; };
// Negotiated only for independent providers. Stock and older workers still
// use the original Plan/Deadline pair, including combined repair plans.
struct DetailDeadline { Deadline deadline; StreamingPacingDetailV1 detail; };
#ifdef _WIN32
// The presenter samples now before drawing. The repair policy samples it
// after drawing and has a separate, optional schedule. Preserve both clocks.
struct RepairPlan {
  RepairRequest repair;
  StreamingFrameMeta frame;
  uint64_t decoded, now, refresh;
};
struct RepairDeadline { RepairDecision repair; Deadline deadline; };
#endif
struct Clock { StreamingCaptureClock sample; uint64_t valid; };
struct Commit {
  uint64_t id, submitted, scheduled;
  int32_t success, latch;
  Clock clock;
};
struct Feedback {
  uint64_t id, qpc, observed;
  uint32_t refresh, count;
};
struct Times { uint64_t a, b, c; };
struct Ready { uint64_t id, decoded, ready, lead, observed; };
struct Sample { uint64_t now; Clock clock; uint64_t window; };
struct Captured {
  StreamingCaptureStats stats;
  StreamingCaptureWindow window;
  int32_t valid;
};
struct Score { StreamingPacingScore stats; int32_t valid; };
struct Hud {
  uint64_t applied, extra;
  Score score;
  StreamingRepaintStats repaint;
};
struct Counters { StreamingPolicyStats stats; Hud hud; };
struct Snapshot { Counters counters; char text[1024]; };
#ifdef _WIN32
// Both the DXGI timing feed and HUD read policy and capture statistics
// together. Only a HUD refresh may advance the graph or request text.
struct PanelRequest { uint64_t now; Clock clock; Ack formatted, graph; };
struct PanelReply { Snapshot snapshot; Captured capture; Ack graph; };
#endif
struct History { uint64_t now, capacity; };
constexpr unsigned MaxPoints = 241; // TimingGraphHistory::SnapshotPoints
struct Points { uint32_t count; StreamingGraphFrame frames[MaxPoints]; };
}
