#include <streaming_portable.hpp>

#include <iostream>
#include <type_traits>

// Keep checks active in Release builds. Verify observable output outside
// callbacks because the binding contains all callback exceptions.
#define CHECK(condition)                                                       \
    do {                                                                       \
        if (!(condition))                                                      \
            throw std::runtime_error("Failed check: " #condition);              \
    } while (false)

namespace {
using namespace streaming;

static_assert(!std::is_copy_constructible_v<Plugin>);
static_assert(std::is_nothrow_move_constructible_v<Plugin>);

StreamInfo sample() {
    StreamInfo stream;
    stream.session_id = 0x8123456789ABCDEFULL;
    stream.generation = 0xFEDCBA9876543210ULL;
    stream.resuming = true;
    stream.app_id = 42;
    stream.width = 3840;
    stream.height = 2160;
    stream.fps = 120;
    stream.bitrate_bps = 5'000'000'000ULL;
    stream.codec = Codec::Hevc;
    stream.bit_depth = BitDepth::Ten;
    stream.chroma = Chroma::Yuv444;
    stream.hdr_requested = true;
    stream.audio = true;
    stream.audio_duration_ms = 5;
    stream.controller = true;
    stream.haptics_pcm = true;
    return stream;
}

void check_stream(const StreamInfo& got) {
    const auto stream = sample();
    CHECK(got.session_id == stream.session_id);
    CHECK(got.generation == stream.generation);
    CHECK(got.resuming == stream.resuming);
    CHECK(got.app_id == stream.app_id);
    CHECK(got.width == stream.width);
    CHECK(got.height == stream.height);
    CHECK(got.fps == stream.fps);
    CHECK(got.bitrate_bps == stream.bitrate_bps);
    CHECK(got.codec == stream.codec);
    CHECK(got.bit_depth == stream.bit_depth);
    CHECK(got.chroma == stream.chroma);
    CHECK(got.hdr_requested == stream.hdr_requested);
    CHECK(got.audio == stream.audio);
    CHECK(got.audio_duration_ms == stream.audio_duration_ms);
    CHECK(got.controller == stream.controller);
    CHECK(got.haptics_pcm == stream.haptics_pcm);
}

template<class Call>
Outcome expect_error(vs_status expected, Call&& call) {
    try {
        call();
    } catch (const Error& error) {
        CHECK(error.status() == expected);
        CHECK(error.outcome().action == Action::Failure);
        CHECK(!error.outcome().reason.empty() && !error.outcome().effect.empty());
        return error.outcome();
    }
    throw std::runtime_error("A call unexpectedly succeeded");
}

void dynamic_plugin(const std::string& path) {
    Host host;
    expect_error(VS_INVALID, [&] { (void)host.load("relative"); });
    expect_error(VS_INVALID, [&] { (void)host.load(path + '\0' + "different"); });
    auto first = host.load(path);
    auto second = Host{}.load(path);
    const auto stream = sample();
    const auto caps = first.capabilities();
    CHECK(caps.prepare && caps.event && caps.invoke);
    auto plan = first.prepare(stream);
    CHECK(plan.stick_deadzone == 4096 && plan.invert_right_y == true && plan.rumble_percent == 50);
    CHECK(!plan.prefer_encoder && !plan.invert_left_y && !plan.haptics_percent);

    const Request query{"example.session", 1, "phase", {}};
    CHECK(first.invoke(query, 1).value == Bytes{0});
    CHECK(first.event(stream, Phase::Activated).action == Action::Fulfilled);
    CHECK(first.invoke(query, 1).value == Bytes{VS_ACTIVATED});
    CHECK(second.invoke(query, 1).value == Bytes{0});
    expect_error(VS_LIMIT, [&] { first.invoke(query, 0); });
    expect_error(VS_UNSUPPORTED, [&] { first.invoke({"example.session", 2, "phase", {}}, 1); });
    expect_error(VS_INVALID, [&] { first.invoke({"example.session", 1, "phase", {0}}, 1); });
    CHECK(first.close() == VS_OK);
    expect_error(VS_UNAVAILABLE, [&] { first.prepare(stream); });
    CHECK(second.event(stream, Phase::AppRetiring).action == Action::Fulfilled);
    CHECK(second.invoke(query, 1).value == Bytes{VS_APP_RETIRING});
}

// Drive the SDK lifecycle scenarios through C++ callbacks and the real C host.
void outcomes() {
    const auto stream = sample();
    StreamInfo observed;
    StreamPlan plan;
    plan.prefer_encoder = std::string(128, 'a') + "/" + std::string(128, 'b');
    plan.rumble_percent = 100;
    plan.haptics_percent = 0;
    plan.stick_deadzone = 32767;
    plan.invert_left_y = true;
    plan.invert_right_y = false;
    Outcome outcome;
    int releases = 0;
    std::vector<Warning> warnings;
    Host host([&](const Warning& warning) {
        warnings.push_back(warning);
        throw std::runtime_error("diagnostics unavailable");
    });
    Hooks hooks;
    hooks.prepare = [&](const StreamInfo& input, const Services&) -> Reply<StreamPlan> {
        observed = input;
        if (outcome.action == Action::Failure)
            throw Error(VS_DENIED, outcome.reason, outcome.effect, outcome.audit_id);
        return {plan, outcome};
    };
    hooks.event = [](const StreamInfo&, Phase, const Services&) -> Outcome {
        throw std::runtime_error("private value");
    };
    hooks.cleanup = [&]() -> Outcome {
        ++releases;
        throw Error(VS_FAILED, "The report was dropped", "Later cleanup continues", 23);
    };
    auto plugin = host.attach(std::move(hooks));
    const auto full = plugin.prepare(stream);
    check_stream(observed);
    CHECK(full.prefer_encoder == plan.prefer_encoder);
    CHECK(full.rumble_percent == 100 && full.haptics_percent == 0);
    CHECK(full.stick_deadzone == 32767 && full.invert_left_y == true && full.invert_right_y == false);
    CHECK(warnings.empty());

    plan = {};
    CHECK(!plugin.prepare(stream).stick_deadzone);
    outcome = Outcome::fallback("No profile", "The host keeps its own defaults", UINT64_MAX);
    const auto fallback = plugin.prepare_with_outcome(stream);
    CHECK(!fallback.value.stick_deadzone && fallback.outcome.action == Action::Fallback);
    CHECK(fallback.outcome.audit_id == UINT64_MAX && warnings.size() == 1);
    CHECK(warnings.back().reason == outcome.reason && warnings.back().outcome == outcome.effect);
    CHECK(warnings.back().audit_id == UINT64_MAX);

    outcome.action = Action::Failure;
    auto failure = expect_error(VS_DENIED, [&] { plugin.prepare(stream); });
    CHECK(failure.audit_id == UINT64_MAX && warnings.back().audit_id == UINT64_MAX);
    outcome = {static_cast<Action>(VS_PENDING), {}, {}, {}};
    expect_error(VS_CONTRACT, [&] { plugin.prepare(stream); });
    outcome = Outcome::fallback("", "Missing explanation");
    expect_error(VS_CONTRACT, [&] { plugin.prepare(stream); });
    outcome = Outcome::degraded(std::string(256, 'x'), "Too long", UINT64_MAX);
    failure = expect_error(VS_CONTRACT, [&] { plugin.prepare(stream); });
    CHECK(failure.audit_id == UINT64_MAX && warnings.back().audit_id == UINT64_MAX);
    outcome = Outcome::fallback("Private input", std::string("ok\0tail", 7), 0);
    failure = expect_error(VS_CONTRACT, [&] { plugin.prepare(stream); });
    CHECK(failure.audit_id == 0 && warnings.back().audit_id == 0);
    CHECK(failure.reason.find("Private") == std::string::npos);
    outcome.action = Action::Failure;
    CHECK(expect_error(VS_CONTRACT, [&] { plugin.prepare(stream); }).audit_id == 0);
    outcome = {Action::Fulfilled, "Contradiction", {}, {}};
    expect_error(VS_CONTRACT, [&] { plugin.prepare(stream); });
    outcome = Outcome::degraded("No matching profile", "Try another encoder", 73);
    plan.prefer_encoder = std::string("ok\0tail", 7);
    CHECK(expect_error(VS_INVALID, [&] { plugin.prepare(stream); }).audit_id == 73);
    CHECK(warnings.back().audit_id == 73);
    plan.prefer_encoder = std::string(258, 'a');
    CHECK(expect_error(VS_INVALID, [&] { plugin.prepare(stream); }).audit_id == 73);
    plan = {};
    plan.stick_deadzone = 32768;
    CHECK(expect_error(VS_CONTRACT, [&] { plugin.prepare(stream); }).audit_id == 73);
    outcome = {};
    plan.stick_deadzone = 65536;
    expect_error(VS_CONTRACT, [&] { plugin.prepare(stream); });
    plan = {};
    plan.rumble_percent = 256;
    expect_error(VS_CONTRACT, [&] { plugin.prepare(stream); });
    plan = {};
    plan.haptics_percent = 256;
    expect_error(VS_CONTRACT, [&] { plugin.prepare(stream); });
    plan = {};
    failure = expect_error(VS_FAILED, [&] { plugin.event(stream, Phase::Connected); });
    CHECK(failure.reason.find("private") == std::string::npos);
    plan.stick_deadzone = 80;
    CHECK(plugin.prepare(stream).stick_deadzone == 80);
    auto moved = std::move(plugin);
    CHECK(plugin.close() == VS_OK && releases == 0);
    CHECK(moved.close() == VS_FAILED && releases == 1);
    CHECK(warnings.back().audit_id == 23);
    CHECK(moved.close() == VS_OK && releases == 1);
}

void services() {
    const Request call{"example.bytes", 1, "echo", {0, 255, 3, 0}};
    Request query = call;
    Bytes observed;
    int count = 0;
    bool missing_reason = false;
    const auto echo = [&](const Request& request) -> Reply<Bytes> {
        ++count;
        if (request.interface_id != call.interface_id || request.major != call.major ||
            request.operation != call.operation)
            throw Error(VS_DENIED, "Method unavailable", "No bytes were delivered", 7);
        if (missing_reason)
            return {request.data, Outcome::fallback("", "No cached reply")};
        return {request.data, Outcome::degraded("No cache", "The latest bytes were returned", 15)};
    };
    Hooks hooks;
    hooks.invoke = echo;
    hooks.event = [&](const StreamInfo&, Phase, const Services& services) {
        const auto reply = services.invoke(query, 4);
        observed = reply.value;
        return reply.outcome;
    };
    auto plugin = Host({}, echo).attach(hooks);
    const auto result = plugin.invoke(call, 4);
    CHECK(result.value == call.data && result.outcome.audit_id == 15);
    const auto outcome = plugin.event(sample(), Phase::Connected);
    CHECK(outcome.action == Action::Degraded && outcome.audit_id == 15);
    CHECK(observed == call.data && count == 2);
    query.operation += '\0';
    expect_error(VS_INVALID, [&] { plugin.invoke(query, 4); });
    expect_error(VS_INVALID, [&] { plugin.event(sample(), Phase::Paused); });
    CHECK(count == 2);
    query.operation = "other";
    CHECK(expect_error(VS_DENIED, [&] { plugin.event(sample(), Phase::Paused); }).audit_id == 7);
    CHECK(expect_error(VS_LIMIT, [&] { plugin.invoke(call, 3); }).audit_id == 15);
    query = call;
    query.data.push_back(9);
    observed.clear();
    CHECK(expect_error(VS_LIMIT, [&] { plugin.event(sample(), Phase::Paused); }).audit_id == 15);
    CHECK(observed.empty());
    const auto after_failure = count;
    expect_error(VS_LIMIT, [&] { plugin.invoke(call, VS_MAX_BYTES + 1); });
    CHECK(count == after_failure);
    query = call;
    observed.clear();
    missing_reason = true;
    expect_error(VS_CONTRACT, [&] { plugin.invoke(call, 4); });
    expect_error(VS_CONTRACT, [&] { plugin.event(sample(), Phase::Connected); });
    CHECK(observed.empty());
    missing_reason = false;
    CHECK(plugin.invoke(call, 4).value == call.data);
    CHECK(plugin.event(sample(), Phase::Connected).audit_id == 15);
    CHECK(observed == call.data);
    auto isolated = Host{}.attach(std::move(hooks));
    expect_error(VS_UNSUPPORTED, [&] { isolated.event(sample(), Phase::Paused); });
    expect_error(VS_UNSUPPORTED, [&] { isolated.prepare(sample()); });
}

// A linked C host can supply services directly. Preserve receipts even
// when rejecting a malformed native reply before it reaches the plugin.
void native_service_receipts() {
    vs_services table{};
    table.invoke = [](void*, const vs_request* req, std::uint8_t*, std::size_t capacity,
                      std::size_t* written, vs_outcome* out) {
        out->action = VS_DEGRADED;
        out->has_audit_id = 1;
        out->audit_id = 891;
        std::memcpy(out->reason, "Cache unavailable", sizeof("Cache unavailable"));
        std::memcpy(out->effect, "Serving a fresh reply", sizeof("Serving a fresh reply"));
        if (!std::strcmp(req->operation, "omitted")) return VS_OK;
        *written = !std::strcmp(req->operation, "empty") ? 0 : capacity + 1;
        if (!std::strcmp(req->operation, "unterminated")) {
            *written = 0;
            std::memset(out->reason, 'x', sizeof(out->reason));
        }
        return VS_OK;
    };
    const Services services(&table);
    for (const auto* operation : {"overflow", "unterminated", "omitted"}) {
        const auto failure = expect_error(VS_CONTRACT, [&] {
            services.invoke({"example.native", 1, operation, {}}, 1);
        });
        CHECK(failure.audit_id == 891);
    }
    const auto empty = services.invoke({"example.native", 1, "empty", {}}, 0);
    CHECK(empty.value.empty() && empty.outcome.audit_id == 891);
}

void reentry() {
    Plugin* active = nullptr;
    vs_status nested = VS_OK;
    vs_status close_during_event = VS_OK;
    vs_status close_during_warning = VS_OK;
    Hooks hooks;
    hooks.event = [&](const StreamInfo& stream, Phase, const Services&) {
        close_during_event = active->close();
        try {
            active->prepare(stream);
        } catch (const Error& error) {
            nested = error.status();
        }
        return Outcome::degraded("No counter", "Session playback continues");
    };
    auto plugin = Host([&](const Warning&) { close_during_warning = active->close(); })
                      .attach(std::move(hooks));
    active = &plugin;
    CHECK(plugin.event(sample(), Phase::Connected).action == Action::Degraded);
    CHECK(nested == VS_BUSY && close_during_event == VS_BUSY && close_during_warning == VS_BUSY);
    CHECK(plugin.capabilities().event);
    CHECK(plugin.close() == VS_OK);
}

void media_observation() {
    const auto stream = sample();
    const Bytes y(11, 10), uv(8, 20);
    const Bytes payload(VS_MAX_BYTES + 1, 42);
    const ByteView packet{payload.data(), payload.size()};
    const CpuVideo cpu{3, 3, PixelFormat::Nv12, {
        {{y.data(), y.size()}, 4}, {{uv.data(), uv.size()}, 4}
    }};
    // The callback verifies descriptors only. No OS surface or fd is opened.
    const DmaBufVideo dma{3, 3, 0x3231564e, UINT64_MAX, {{0, 0, 16, 9}, {7, 1024, 16}}};
    int count = 0;
    Outcome response;
    std::function<bool(const MediaView&)> inspect;
    bool matched = false;
    Hooks hooks;
    hooks.observe = [&](const StreamInfo& info, const MediaView& view) {
        check_stream(info);
        ++count;
        matched = view.sequence == UINT64_MAX && view.timestamp_ns == 456 && inspect(view);
        return response;
    };
    auto plugin = Host{}.attach(std::move(hooks));
    const auto caps = plugin.capabilities();
    CHECK(caps.observe && !caps.prepare && !caps.event && !caps.invoke);
    auto send = [&](const auto& frame) {
        matched = false;
        return plugin.observe(stream, {UINT64_MAX, 456, frame});
    };

    inspect = [&](const MediaView& view) {
        const auto& raw = std::get<CpuVideo>(view.content);
        const auto& luma = raw.planes.at(0);
        const auto& chroma = raw.planes.at(1);
        return raw.width == 3 && raw.height == 3 && raw.format == PixelFormat::Nv12 &&
               raw.planes.size() == 2 && luma.stride == 4 && luma.bytes.data == y.data() &&
               luma.bytes.size == 11 && chroma.bytes.data == uv.data() && chroma.bytes.size == 8;
    };
    CHECK(send(cpu).action == Action::Fulfilled && matched);
    auto invalid = cpu;
    invalid.height = 4;
    expect_error(VS_INVALID, [&] { send(invalid); });
    CHECK(!matched && count == 1);

    inspect = [&](const MediaView& view) {
        const auto& frame = std::get<DmaBufVideo>(view.content);
        return frame.width == 3 && frame.height == 3 && frame.fourcc == dma.fourcc &&
               frame.modifier == dma.modifier && frame.planes.size() == 2 &&
               frame.planes.at(0).acquire_fence == 9 && frame.planes.at(0).fd == 0 &&
               frame.planes.at(1).fd == 7 && frame.planes.at(1).stride == 16 &&
               frame.planes.at(1).offset == 1024 && frame.planes.at(1).acquire_fence == -1;
    };
    CHECK(send(dma).action == Action::Fulfilled && matched);
    for (auto storage : {SurfaceKind::D3D11, SurfaceKind::CvPixelBuffer, SurfaceKind::AHardwareBuffer}) {
        const NativeVideo frame{320, 240, PixelFormat::Bgra8, storage, UINTPTR_MAX,
                                storage == SurfaceKind::D3D11 ? 5u : 0u};
        inspect = [frame](const MediaView& view) {
            const auto& native = std::get<NativeVideo>(view.content);
            return native.storage == frame.storage && native.format == frame.format &&
                   native.width == 320 && native.height == 240 &&
                   native.handle == frame.handle && native.subresource == frame.subresource;
        };
        CHECK(send(frame).action == Action::Fulfilled && matched);
    }
    inspect = [&](const MediaView& view) {
        const auto& video = std::get<CodedVideo>(view.content);
        return video.codec == Codec::Hevc && video.bytes.data == payload.data() &&
               video.bytes.size == payload.size() && video.keyframe && video.after_invalidation;
    };
    CHECK(send(CodedVideo{Codec::Hevc, packet, true, true}).action == Action::Fulfilled && matched);
    inspect = [&](const MediaView& view) {
        const auto bytes = std::get<OpusPacket>(view.content).bytes;
        return bytes.data == y.data() && bytes.size == y.size();
    };
    const OpusPacket opus{{y.data(), y.size()}};
    response = Outcome::fallback("No meter", "");
    expect_error(VS_CONTRACT, [&] { send(opus); });
    response = Outcome::degraded("No meter", "Audio remains unchanged", 29);
    CHECK(send(opus).audit_id == 29 && matched);
    response = {};
    CHECK(send(opus).action == Action::Fulfilled && matched && count == 9);
}

// Shared observer module from tests/media_plugin.c. Check the independently
// readable counter after bad input and a dropped diagnostic.
void dynamic_observer(const std::string& path) {
    std::optional<std::uint64_t> audit;
    auto plugin = Host([&](const Warning& warning) {
        audit = warning.audit_id;
        throw std::runtime_error("diagnostic dropped");
    }).load(path);
    const auto caps = plugin.capabilities();
    CHECK(caps.observe && caps.invoke && !caps.event && !caps.prepare);
    const auto count = [&] {
        return plugin.invoke({"example.media", 1, "count", {}}, 8).value;
    };
    CHECK(count() == Bytes(8, 0));
    const Bytes data{1, 0, 2, 0};
    const ByteView bytes{data.data(), data.size()};
    const auto result = plugin.observe(sample(), {1, 1, CodedVideo{Codec::Hevc, bytes}});
    CHECK(result.action == Action::Degraded && result.audit_id == 1000 + VS_CODED_VIDEO);
    CHECK(audit == result.audit_id);
    CHECK(count() == Bytes({1, 0, 0, 0, 0, 0, 0, 0}));
    expect_error(VS_INVALID, [&] { plugin.observe(sample(), {2, 2, OpusPacket{}}); });
    CHECK(count() == Bytes({1, 0, 0, 0, 0, 0, 0, 0}));
    CHECK(plugin.observe(sample(), {3, 3, OpusPacket{bytes}}).action == Action::Fulfilled);
    CHECK(count() == Bytes({2, 0, 0, 0, 0, 0, 0, 0}));
    CHECK(data == Bytes({1, 0, 2, 0}));
}

void rejected_plugin(const std::string& path) {
    std::vector<Warning> warnings;
    Host host([&](const Warning& entry) { warnings.push_back(entry); });
    const auto failure = expect_error(VS_INCOMPATIBLE, [&] { (void)host.load(path, {}); });
    CHECK(!failure.audit_id && warnings.size() == 2);
    CHECK(warnings[0].warning == "plugin.rollback" && warnings[0].audit_id == 8702);
    CHECK(!warnings[0].reason.empty() && !warnings[0].outcome.empty());
    CHECK(warnings[1].warning == "plugin.open" && !warnings[1].audit_id);

    warnings.clear();
    std::vector<Warning> rollback;
    const auto route = [&](const Warning& entry) {
        rollback.push_back(entry);
        throw std::runtime_error("diagnostic dropped");
    };
    const auto retry = expect_error(VS_INCOMPATIBLE, [&] { (void)host.load(path, route); });
    CHECK(retry.reason == failure.reason && !retry.audit_id);
    CHECK(rollback.size() == 1 && rollback.front().audit_id == 8702);
    CHECK(warnings.size() == 1 && warnings.front().warning == "plugin.open");

    // Pre-factory rejection has no cleanup. The original vs_open path
    // also remains available to callers using a prefix-era runtime.
    expect_error(VS_INVALID, [&] { (void)host.load("relative", route); });
    expect_error(VS_INCOMPATIBLE, [&] { (void)host.load(path); });
    CHECK(rollback.size() == 1 && warnings.size() == 3);
}

void linked_factory() {
    const vs_entry_fn valid = [](std::uint32_t abi, std::size_t size, vs_plugin* table) {
        return publish(abi, size, table, [] {
            Hooks hooks;
            hooks.prepare = [](const StreamInfo&, const Services&) {
                StreamPlan plan;
                plan.stick_deadzone = 250;
                return plan;
            };
            return hooks;
        });
    };
    const vs_entry_fn rejected = [](std::uint32_t abi, std::size_t size, vs_plugin* table) {
        return publish(abi, size, table, [] {
            Hooks hooks; // No operations. Rollback still owns cleanup.
            hooks.cleanup = []() -> Outcome {
                throw Error(VS_FAILED, "No final report", "The instance is closed", 52);
            };
            return hooks;
        });
    };
    Host host;
    std::vector<Warning> warnings;
    const auto route = [&](const Warning& warning) { warnings.push_back(warning); };
    expect_error(VS_INVALID, [&] { (void)host.create(nullptr, route); });
    CHECK(warnings.empty());
    const auto failure = expect_error(VS_INVALID, [&] { (void)host.create(rejected, route); });
    CHECK(!failure.audit_id && warnings.size() == 1 && warnings[0].audit_id == 52);
    CHECK(host.create(valid).prepare(sample()).stick_deadzone == 250);
}

void prefix_factory() {
    constexpr std::size_t prefix = offsetof(vs_plugin, observe);
    vs_plugin table{};
    int setups = 0;
    int releases = 0;
    const auto make = [&] {
        ++setups;
        Hooks hooks;
        hooks.prepare = [](const StreamInfo&, const Services&) { return StreamPlan{}; };
        hooks.cleanup = [&] { ++releases; return Outcome{}; };
        return hooks;
    };
    CHECK(publish(VS_ABI_VERSION, prefix - 1, &table, make) == VS_INCOMPATIBLE);
    CHECK(publish(VS_ABI_VERSION, prefix + 1, &table, make) == VS_INCOMPATIBLE);
    CHECK(!setups);
    const vs_observe_fn guard = [](void*, const vs_stream*, const vs_media*, vs_outcome*) {
        return VS_FAILED;
    };
    table.observe = guard;
    CHECK(publish(VS_ABI_VERSION, prefix, &table, make) == VS_OK);
    CHECK(table.struct_size == prefix && table.prepare && table.observe == guard);
    {
        auto plugin = Host{}.attach_raw(table);
        CHECK(plugin.capabilities().prepare && !plugin.capabilities().observe);
        CHECK(!plugin.prepare(sample()).prefer_encoder);
    }
    CHECK(setups == 1 && releases == 1);

    const auto observer = [&] {
        Hooks hooks = make();
        hooks.observe = [](const StreamInfo&, const MediaView&) { return Outcome{}; };
        return hooks;
    };
    CHECK(publish(VS_ABI_VERSION, prefix, &table, observer) == VS_INCOMPATIBLE);
    CHECK(setups == 2 && releases == 2 && !table.context);
}

void registration() {
    int releases = 0;
    int setups = 0;
    const auto make = [&] {
        ++setups;
        Hooks hooks;
        hooks.prepare = [](const StreamInfo&, const Services&) { return StreamPlan{}; };
        hooks.cleanup = [&] { ++releases; return Outcome{}; };
        return hooks;
    };
    vs_plugin table{};
    CHECK(publish(0, sizeof(table), &table, make) == VS_INCOMPATIBLE);
    CHECK(publish(VS_ABI_VERSION, sizeof(table) - 1, &table, make) == VS_INCOMPATIBLE);
    CHECK(publish(VS_ABI_VERSION, sizeof(table), nullptr, make) == VS_INVALID);
    CHECK(setups == 0 && !table.context);
    CHECK(publish(VS_ABI_VERSION, sizeof(table), &table, []() -> Hooks {
        throw std::runtime_error("factory failure");
    }) == VS_FAILED);
    CHECK(!table.context);
    {
        auto plugin = Host{}.attach(make());
        plugin = Host{}.attach(make());
        CHECK(setups == 2 && releases == 1);
    }
    CHECK(releases == 2);

    // An embedded C, JNI or other native provider can supply its own table.
    CHECK(publish(VS_ABI_VERSION, sizeof(table), &table, make) == VS_OK);
    auto* context = table.context;
    table.abi_version = 0;
    expect_error(VS_INCOMPATIBLE, [&] { (void)Host{}.attach_raw(table); });
    CHECK(table.context == context && releases == 2);
    table.abi_version = VS_ABI_VERSION;
    {
        auto plugin = Host{}.attach_raw(table);
        CHECK(!table.context && !table.destroy && !table.prepare);
        CHECK(!plugin.prepare(sample()).stick_deadzone);
    }
    CHECK(releases == 3);

    // A C++ registration failure runs rollback and keeps the startup error.
    std::vector<Warning> warnings;
    Host host([&](const Warning& warning) { warnings.push_back(warning); });
    Hooks invalid;
    invalid.cleanup = [&]() -> Outcome {
        ++releases;
        throw Error(VS_FAILED, "unsafe\ntext", "Rollback failed", 99);
    };
    expect_error(VS_INVALID, [&] { (void)host.attach(std::move(invalid)); });
    CHECK(releases == 4 && warnings.size() == 2);
    CHECK(warnings.back().audit_id == 99);
    CHECK(warnings.back().reason.find("unsafe") == std::string::npos);
}

} // namespace

int main(int argc, char** argv) {
    try {
        CHECK(argc >= 2 && argc <= 4);
        if (argc >= 3) dynamic_observer(argv[2]);
        if (argc == 4) rejected_plugin(argv[3]);
        registration();
        linked_factory();
        prefix_factory();
        reentry();
        native_service_receipts();
        media_observation();
        dynamic_plugin(argv[1]);
        services();
        outcomes();
        return 0;
    } catch (const std::exception& error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
