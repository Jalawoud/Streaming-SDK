// A complete C++ plugin equivalent to tests/session_plugin.c. No host library
// is needed to build it. All state belongs to one plugin instance.
#include <streaming_portable.hpp>

namespace {
using namespace streaming;

Hooks controller_profile() {
    Hooks hooks;
    hooks.prepare = [](const StreamInfo&, const Services&) {
        StreamPlan plan;
        plan.stick_deadzone = 4096;
        plan.invert_right_y = true;
        plan.rumble_percent = 50;
        return plan;
    };

    const auto last_phase = std::make_shared<std::uint8_t>(0);
    hooks.event = [last_phase](const StreamInfo&, Phase phase, const Services&) {
        *last_phase = static_cast<std::uint8_t>(phase);
        return Outcome{};
    };
    hooks.invoke = [last_phase](const Request& request) {
        if (request.interface_id != "example.session" || request.major != 1 ||
            request.operation != "phase")
            throw Error(VS_UNSUPPORTED, "The plugin exposes only example.session/1 phase",
                        "No other operation was dispatched");
        if (!request.data.empty())
            throw Error(VS_INVALID, "A phase query requires an empty request",
                        "The plugin did not return a phase");
        return Bytes{*last_phase};
    };
    return hooks;
}
} // namespace

STREAMING_PLUGIN(controller_profile)
