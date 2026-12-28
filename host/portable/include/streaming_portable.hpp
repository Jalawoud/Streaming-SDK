#ifndef STREAMING_PORTABLE_HPP
#define STREAMING_PORTABLE_HPP

// Header-only C++17 bindings. Only the C ABI crosses a module boundary.
#include "streaming_portable.h"

#include <array>
#include <cstddef>
#include <cstdint>
#include <cstring>
#include <functional>
#include <initializer_list>
#include <memory>
#include <optional>
#include <stdexcept>
#include <string>
#include <string_view>
#include <utility>
#include <variant>
#include <vector>

namespace streaming {

enum class Codec : std::uint32_t { H264 = VS_H264, Hevc = VS_HEVC, Av1 = VS_AV1, PyroWave = VS_PYROWAVE };
enum class BitDepth : std::uint32_t { Eight = 8, Ten = 10 };
enum class Chroma : std::uint32_t { Yuv420 = 420, Yuv444 = 444 };
enum class Phase : std::uint32_t {
    Preparing = VS_PREPARING,
    Activated = VS_ACTIVATED,
    Connected = VS_CONNECTED,
    Paused = VS_PAUSED,
    Aborted = VS_ABORTED,
    Ended = VS_ENDED,
    AppStarting = VS_APP_STARTING,
    AppRunning = VS_APP_RUNNING,
    AppLaunchFailed = VS_APP_LAUNCH_FAILED,
    AppStatusUnavailable = VS_APP_STATUS_UNAVAILABLE,
    AppExited = VS_APP_EXITED,
    AppUnsuccessfulExit = VS_APP_UNSUCCESSFUL_EXIT,
    AppRetiring = VS_APP_RETIRING,
};

// A host may have several live generations of the same session. Consumers
// should key transient effects by both session_id and generation.
struct StreamInfo {
    std::uint64_t session_id = 0;
    std::uint64_t generation = 0;
    bool resuming = false;
    std::uint32_t app_id = 0;
    std::uint32_t width = 0;
    std::uint32_t height = 0;
    std::uint32_t fps = 0;
    std::uint64_t bitrate_bps = 0;
    Codec codec = Codec::H264;
    BitDepth bit_depth = BitDepth::Eight;
    Chroma chroma = Chroma::Yuv420;
    bool hdr_requested = false;
    bool audio = false;
    std::uint32_t audio_duration_ms = 0;
    bool controller = false;
    bool haptics_pcm = false;
};

// Missing preferences preserve host defaults. A present false or zero is
// a specific request. The host still owns device selection and permissions.
struct StreamPlan {
    std::optional<std::string> prefer_encoder;
    // Keep the ABI widths until validation so out-of-range suggestions
    // cannot wrap into the accepted range before the host sees them.
    std::optional<std::uint32_t> rumble_percent;
    std::optional<std::uint32_t> haptics_percent;
    std::optional<std::uint32_t> stick_deadzone;
    std::optional<bool> invert_left_y;
    std::optional<bool> invert_right_y;
};

enum class Action : std::uint32_t {
    Fulfilled = VS_FULFILLED, Fallback = VS_FALLBACK,
    Degraded = VS_DEGRADED, Failure = VS_FAILURE
};

struct Outcome {
    Action action = Action::Fulfilled;
    std::string reason;
    std::string effect;
    std::optional<std::uint64_t> audit_id;

    static Outcome fallback(std::string reason, std::string effect,
                            std::optional<std::uint64_t> audit_id = {}) {
        return {Action::Fallback, std::move(reason), std::move(effect), audit_id};
    }

    static Outcome degraded(std::string reason, std::string effect,
                            std::optional<std::uint64_t> audit_id = {}) {
        return {Action::Degraded, std::move(reason), std::move(effect), audit_id};
    }
};

template<class T> struct Reply {
    T value;
    Outcome outcome;

    // A plain callback result acknowledges fulfillment.
    Reply(T result, Outcome completion = {}) : value(std::move(result)), outcome(std::move(completion)) {}
};

class Error : public std::runtime_error {
public:
    Error(vs_status status, std::string reason, std::string effect,
          std::optional<std::uint64_t> audit_id = {})
        : std::runtime_error(reason), status_(status == VS_OK ? VS_FAILED : status),
          outcome_{Action::Failure, std::move(reason), std::move(effect), audit_id} {}

    vs_status status() const noexcept { return status_; }
    const Outcome& outcome() const noexcept { return outcome_; }

private:
    vs_status status_;
    Outcome outcome_;
};

using Bytes = std::vector<std::uint8_t>;
struct Request {
    std::string interface_id;
    std::uint32_t major = 0;
    std::string operation;
    Bytes data;
};
using Service = std::function<Reply<Bytes>(const Request&)>;

struct Capabilities {
    bool prepare = false, event = false, invoke = false, observe = false;
};

// All media data and OS handles are borrowed, read-only and scoped to one
// synchronous observation. The views do not own, duplicate or close them.
enum class PixelFormat : std::uint32_t {
    Unspecified = 0, Rgba8 = VS_RGBA8, Bgra8 = VS_BGRA8, Rgb10a2 = VS_RGB10A2, Bgr10a2 = VS_BGR10A2,
    Rgba16Float = VS_RGBA16_FLOAT, Nv12 = VS_NV12, P010 = VS_P010, I420 = VS_I420,
    I444 = VS_I444, I420P10 = VS_I420P10, I444P10 = VS_I444P10
};
enum class SurfaceKind : std::uint32_t {
    Unspecified = 0, D3D11 = VS_D3D11, CvPixelBuffer = VS_CV_PIXEL_BUFFER, AHardwareBuffer = VS_AHARDWAREBUFFER
};

struct ByteView {
    const std::uint8_t* data = nullptr;
    std::size_t size = 0;
    const std::uint8_t* begin() const noexcept { return data; }
    const std::uint8_t* end() const noexcept { return size ? data + size : data; }
};

struct CpuPlane {
    ByteView bytes;
    std::uint32_t stride = 0;
};

struct DmaBufPlane {
    std::int32_t fd = -1;
    std::uint64_t offset = 0;
    std::uint32_t stride = 0;
    std::int32_t acquire_fence = -1;
};

// Metadata stays on the stack, including during a multi-plane callback.
template<class Plane> class Planes {
public:
    Planes() = default;
    Planes(std::initializer_list<Plane> planes) {
        for (const auto& plane : planes) add(plane);
    }
    void add(Plane plane) {
        if (count_ == storage_.size())
            throw Error(VS_LIMIT, "Too many planes in a frame", "The observer received no frame");
        storage_[count_++] = plane;
    }
    std::size_t size() const noexcept { return count_; }
    const Plane* begin() const noexcept { return storage_.data(); }
    const Plane* end() const noexcept { return begin() + count_; }
    const Plane& at(std::size_t index) const {
        if (index >= count_) throw std::out_of_range("No such media plane");
        return storage_[index];
    }

private:
    std::array<Plane, VS_MAX_PLANES> storage_{};
    std::size_t count_ = 0;
};

struct CpuVideo {
    std::uint32_t width = 0, height = 0;
    PixelFormat format{};
    Planes<CpuPlane> planes;
};
struct DmaBufVideo {
    std::uint32_t width = 0, height = 0, fourcc = 0;
    std::uint64_t modifier{};
    Planes<DmaBufPlane> planes;
};
struct NativeVideo {
    std::uint32_t width = 0, height = 0;
    PixelFormat format{};
    SurfaceKind storage{};
    std::uint64_t handle{};
    std::uint64_t subresource = 0; // D3D11 only
};
struct CodedVideo {
    Codec codec = Codec::H264;
    ByteView bytes;
    bool keyframe = false;
    bool after_invalidation = false;
};
struct OpusPacket {
    ByteView bytes;
};
struct MediaView {
    std::uint64_t sequence{};
    std::uint64_t timestamp_ns{};
    std::variant<CpuVideo, DmaBufVideo, NativeVideo, CodedVideo, OpusPacket> content;
};

namespace detail {

inline vs_stream encode(const StreamInfo& s) noexcept {
    return {s.session_id, s.generation, s.bitrate_bps, s.app_id, s.width, s.height, s.fps,
            static_cast<std::uint32_t>(s.codec), static_cast<std::uint32_t>(s.bit_depth),
            static_cast<std::uint32_t>(s.chroma), s.audio_duration_ms,
            (s.resuming ? VS_RESUMING : 0u) | (s.hdr_requested ? VS_HDR_REQUESTED : 0u) |
            (s.audio ? VS_AUDIO : 0u) | (s.controller ? VS_CONTROLLER : 0u) |
            (s.haptics_pcm ? VS_HAPTICS_PCM : 0u)};
}

inline StreamInfo decode(const vs_stream& s) noexcept {
    return {s.session_id, s.generation, (s.flags & VS_RESUMING) != 0, s.app_id,
            s.width, s.height, s.fps, s.bitrate_bps, static_cast<Codec>(s.codec),
            static_cast<BitDepth>(s.bit_depth), static_cast<Chroma>(s.chroma),
            (s.flags & VS_HDR_REQUESTED) != 0, (s.flags & VS_AUDIO) != 0, s.audio_duration_ms,
            (s.flags & VS_CONTROLLER) != 0, (s.flags & VS_HAPTICS_PCM) != 0};
}

inline vs_media encode(const MediaView& view, std::array<vs_plane, VS_MAX_PLANES>& planes) {
    vs_media media{};
    media.sequence = view.sequence;
    media.timestamp_ns = view.timestamp_ns;
    media.planes = planes.data();
    media.kind = VS_RAW_VIDEO;
    media.storage = VS_CPU;
    const auto next = [&]() -> vs_plane& { return planes[media.plane_count++]; };
    if (const auto* cpu = std::get_if<CpuVideo>(&view.content)) {
        media.width = cpu->width;
        media.height = cpu->height;
        media.format = static_cast<std::uint32_t>(cpu->format);
        for (const auto& p : cpu->planes)
            next() = {p.bytes.data, p.bytes.size, 0, 0, p.stride, -1};
    } else if (const auto* dma = std::get_if<DmaBufVideo>(&view.content)) {
        media.storage = VS_DMABUF;
        media.width = dma->width;
        media.height = dma->height;
        media.format = dma->fourcc;
        media.modifier = dma->modifier;
        for (const auto& p : dma->planes)
            next() = {nullptr, 0, static_cast<std::uint64_t>(p.fd), p.offset, p.stride, p.acquire_fence};
    } else if (const auto* surface = std::get_if<NativeVideo>(&view.content)) {
        media.storage = static_cast<std::uint32_t>(surface->storage);
        media.width = surface->width;
        media.height = surface->height;
        media.format = static_cast<std::uint32_t>(surface->format);
        next() = {nullptr, 0, surface->handle, surface->subresource, 0, -1};
    } else {
        ByteView bytes;
        if (const auto* video = std::get_if<CodedVideo>(&view.content)) {
            media.kind = VS_CODED_VIDEO;
            media.format = static_cast<std::uint32_t>(video->codec);
            media.flags = (video->keyframe ? VS_KEYFRAME : 0u) |
                          (video->after_invalidation ? VS_AFTER_INVALIDATION : 0u);
            bytes = video->bytes;
        } else {
            media.kind = VS_OPUS;
            bytes = std::get<OpusPacket>(view.content).bytes;
        }
        next() = {bytes.data, bytes.size, 0, 0, 0, -1};
    }
    return media;
}

inline MediaView decode(const vs_media& media) {
    if (!media.planes || !media.plane_count || media.plane_count > VS_MAX_PLANES)
        throw Error(VS_INVALID, "Invalid media plane count", "The observer received no frame");
    const auto& first = media.planes[0];
    const ByteView bytes{first.data, first.size};
    if (media.kind == VS_OPUS)
        return {media.sequence, media.timestamp_ns, OpusPacket{bytes}};
    if (media.kind == VS_CODED_VIDEO)
        return {media.sequence, media.timestamp_ns,
                CodedVideo{static_cast<Codec>(media.format), bytes, (media.flags & VS_KEYFRAME) != 0,
                           (media.flags & VS_AFTER_INVALIDATION) != 0}};

    const auto format = static_cast<PixelFormat>(media.format);
    if (media.storage == VS_CPU) {
        CpuVideo video{media.width, media.height, format, {}};
        for (std::size_t i = 0; i < media.plane_count; ++i) {
            const auto& p = media.planes[i];
            video.planes.add({{p.data, p.size}, p.stride});
        }
        return {media.sequence, media.timestamp_ns, video};
    }
    if (media.storage == VS_DMABUF) {
        DmaBufVideo video{media.width, media.height, media.format, media.modifier, {}};
        for (std::size_t i = 0; i < media.plane_count; ++i) {
            const auto& p = media.planes[i];
            video.planes.add({static_cast<std::int32_t>(p.handle), p.offset, p.stride, p.acquire_fence});
        }
        return {media.sequence, media.timestamp_ns, video};
    }
    return {media.sequence, media.timestamp_ns,
            NativeVideo{media.width, media.height, format, static_cast<SurfaceKind>(media.storage),
                        first.handle, first.offset}};
}

template<std::size_t N>
bool copy_text(char (&buffer)[N], std::string_view text) noexcept {
    if (text.size() >= N || text.find('\0') != std::string_view::npos) return false;
    if (!text.empty()) std::memcpy(buffer, text.data(), text.size());
    buffer[text.size()] = '\0';
    return true;
}

template<std::size_t N>
std::string read_text(const char (&buffer)[N], std::optional<std::uint64_t> audit_id) {
    const auto* end = std::char_traits<char>::find(buffer, N, '\0');
    if (!end)
        throw Error(VS_CONTRACT, "A native reply omitted its terminator",
                    "The reply was discarded", audit_id);
    return {buffer, end};
}

inline vs_plan encode(const StreamPlan& p, std::optional<std::uint64_t> audit_id) {
    vs_plan out{};
    const auto put = [&](std::uint32_t field, const auto& value, std::uint32_t& dest) {
        if (value) {
            out.fields |= field;
            dest = *value;
        }
    };
    put(VS_RUMBLE_PERCENT, p.rumble_percent, out.rumble_percent);
    put(VS_HAPTICS_PERCENT, p.haptics_percent, out.haptics_percent);
    put(VS_STICK_DEADZONE, p.stick_deadzone, out.stick_deadzone);
    put(VS_INVERT_LEFT_Y, p.invert_left_y, out.invert_left_y);
    put(VS_INVERT_RIGHT_Y, p.invert_right_y, out.invert_right_y);
    if (p.prefer_encoder) {
        if (!copy_text(out.prefer_encoder, *p.prefer_encoder))
            throw Error(VS_INVALID, "Invalid encoder name length or embedded NUL",
                        "The host receives no session preferences", audit_id);
        out.fields |= VS_PREFER_ENCODER;
    }
    return out;
}

// The C runtime validates the presence mask, ranges and string termination.
inline StreamPlan decode(const vs_plan& p, std::optional<std::uint64_t> audit_id) {
    StreamPlan result;
    if (p.fields & VS_PREFER_ENCODER) result.prefer_encoder = read_text(p.prefer_encoder, audit_id);
    if (p.fields & VS_RUMBLE_PERCENT) result.rumble_percent = p.rumble_percent;
    if (p.fields & VS_HAPTICS_PERCENT) result.haptics_percent = p.haptics_percent;
    if (p.fields & VS_STICK_DEADZONE) result.stick_deadzone = p.stick_deadzone;
    if (p.fields & VS_INVERT_LEFT_Y) result.invert_left_y = p.invert_left_y != 0;
    if (p.fields & VS_INVERT_RIGHT_Y) result.invert_right_y = p.invert_right_y != 0;
    return result;
}

inline std::optional<std::uint64_t> receipt(const vs_outcome& value) noexcept {
    if (value.has_audit_id == 1) return value.audit_id;
    return std::nullopt;
}

inline Outcome decode(const vs_outcome& value) {
    const auto id = receipt(value);
    return {static_cast<Action>(value.action), read_text(value.reason, id), read_text(value.effect, id), id};
}

inline vs_status report(vs_outcome& out, vs_status status, const Outcome& value) noexcept {
    out = {};
    if (!copy_text(out.reason, value.reason) || !copy_text(out.effect, value.effect)) {
        out = {};
        out.action = VS_FAILURE;
        copy_text(out.reason, "An explanation was too long or contained a NUL");
        copy_text(out.effect, "The callback result cannot be used");
        status = VS_CONTRACT;
    } else {
        out.action = static_cast<std::uint32_t>(value.action);
    }
    // Substituting a safe diagnostic never changes the original receipt.
    out.has_audit_id = value.audit_id.has_value();
    out.audit_id = value.audit_id.value_or(0);
    return status;
}

// Never send arbitrary exception text (which can include user data) across
// the ABI. An explicit Error carries the author's log-safe explanation.
template<class Call>
vs_status dispatch(vs_outcome* out, std::string_view effect, Call&& call) noexcept {
    if (!out) return VS_INVALID;
    try {
        return report(*out, VS_OK, call());
    } catch (const Error& error) {
        return report(*out, error.status(), error.outcome());
    } catch (...) {
        *out = {};
        out->action = VS_FAILURE;
        copy_text(out->reason, "A C++ callback threw an exception");
        copy_text(out->effect, effect);
        return VS_FAILED;
    }
}

// Shared by host services and plugin-defined methods.
inline vs_status invoke(void* context, const vs_request* req, std::uint8_t* output,
                        std::size_t capacity, std::size_t* written, vs_outcome* out) noexcept {
    if (!context || !req || !written || !req->interface_id || !req->operation ||
        (!req->data && req->size) || (!output && capacity) || req->size > VS_MAX_BYTES)
        return VS_INVALID;
    *written = 0;
    return dispatch(out, "The caller receives no service reply", [&] {
        Request input{req->interface_id, req->major, req->operation, {}};
        if (req->size) input.data.assign(req->data, req->data + req->size);
        auto reply = (*static_cast<Service*>(context))(input);
        if (reply.value.size() > capacity)
            throw Error(VS_LIMIT, "The service reply exceeds the supplied capacity",
                        "The caller receives no partial reply", reply.outcome.audit_id);
        if (!reply.value.empty()) std::memcpy(output, reply.value.data(), reply.value.size());
        *written = reply.value.size();
        return std::move(reply.outcome);
    });
}

template<class Call>
Reply<Bytes> request(const Request& req, std::size_t capacity, Call&& call) {
    if (capacity > VS_MAX_BYTES || req.data.size() > VS_MAX_BYTES)
        throw Error(VS_LIMIT, "The service request or capacity exceeds the ABI limit",
                    "The service was not called");
    if (req.interface_id.find('\0') != std::string::npos || req.operation.find('\0') != std::string::npos)
        throw Error(VS_INVALID, "A service identifier contains a NUL", "The service was not called");
    const vs_request input{req.interface_id.c_str(), req.operation.c_str(), req.major,
                           req.data.data(), req.data.size()};
    Bytes buffer(capacity);
    // A direct service must acknowledge even an empty reply.
    std::size_t written = SIZE_MAX;
    vs_outcome result{};
    auto status = call(&input, buffer.data(), capacity, &written, &result);
    auto outcome = decode(result);
    if (status != VS_OK)
        throw Error(status, std::move(outcome.reason), std::move(outcome.effect), outcome.audit_id);
    if (written > capacity)
        throw Error(VS_CONTRACT, "The service omitted or exceeded the reply byte count",
                    "The reply was discarded", outcome.audit_id);
    buffer.resize(written);
    return {std::move(buffer), std::move(outcome)};
}

} // namespace detail

// Valid only on the current callback stack. The host supplies all authority.
class Services {
public:
    explicit Services(const vs_services* services) noexcept : services_(services) {}
    Services(const Services&) = delete;
    Services& operator=(const Services&) = delete;

    Reply<Bytes> invoke(const Request& request, std::size_t capacity = VS_MAX_BYTES) const {
        if (!services_ || !services_->invoke)
            throw Error(VS_UNSUPPORTED, "No host service was supplied", "The service was not called");
        return detail::request(request, capacity, [&](auto... args) {
            return services_->invoke(services_->context, args...);
        });
    }

private:
    const vs_services* services_;
};

struct Hooks {
    std::function<Reply<StreamPlan>(const StreamInfo&, const Services&)> prepare;
    std::function<Outcome(const StreamInfo&, Phase, const Services&)> event;
    Service invoke;
    std::function<Outcome()> cleanup;
    std::function<Outcome(const StreamInfo&, const MediaView&)> observe;
};

namespace detail {
inline vs_status prepare(void* ctx, const vs_services* services, const vs_stream* stream,
                         vs_plan* plan, vs_outcome* out) noexcept {
    if (!ctx || !stream || !plan) return VS_INVALID;
    return dispatch(out, "The host receives no session preferences", [&] {
        auto reply = static_cast<Hooks*>(ctx)->prepare(decode(*stream), Services(services));
        *plan = encode(reply.value, reply.outcome.audit_id);
        return std::move(reply.outcome);
    });
}

inline vs_status event(void* ctx, const vs_services* services, const vs_stream* stream,
                       std::uint32_t phase, vs_outcome* out) noexcept {
    if (!ctx || !stream) return VS_INVALID;
    return dispatch(out, "The notification remains unconfirmed", [&] {
        return static_cast<Hooks*>(ctx)->event(decode(*stream), static_cast<Phase>(phase), Services(services));
    });
}

inline vs_status observe(void* ctx, const vs_stream* stream, const vs_media* media,
                         vs_outcome* out) noexcept {
    if (!ctx || !stream || !media) return VS_INVALID;
    return dispatch(out, "The host continues without this observation", [&] {
        return static_cast<Hooks*>(ctx)->observe(decode(*stream), decode(*media));
    });
}

inline vs_status plugin_invoke(void* ctx, const vs_request* req, std::uint8_t* output,
                               std::size_t capacity, std::size_t* written, vs_outcome* out) noexcept {
    if (!ctx) return VS_INVALID;
    return invoke(&static_cast<Hooks*>(ctx)->invoke, req, output, capacity, written, out);
}

inline vs_status destroy(void* ctx, vs_outcome* out) noexcept {
    std::unique_ptr<Hooks> hooks(static_cast<Hooks*>(ctx));
    return dispatch(out, "Independent cleanup can continue", [&] {
        return hooks && hooks->cleanup ? hooks->cleanup() : Outcome{};
    });
}

inline vs_plugin table(Hooks* hooks) noexcept {
    vs_plugin result{};
    result.abi_version = VS_ABI_VERSION;
    result.struct_size = sizeof(result);
    result.context = hooks;
    if (hooks->prepare) result.prepare = prepare;
    if (hooks->event) result.event = event;
    if (hooks->invoke) result.invoke = plugin_invoke;
    if (hooks->observe) result.observe = observe;
    result.destroy = destroy;
    return result;
}
} // namespace detail

// Dynamic and linked C entry points can both use this helper. Check the
// caller's layout before running any user code or touching the output.
template<class Factory>
vs_status publish(std::uint32_t abi, std::size_t size, vs_plugin* plugin, Factory&& factory) noexcept {
    constexpr std::size_t session_size = offsetof(vs_plugin, observe);
    if (abi != VS_ABI_VERSION || (size != session_size && size < sizeof(vs_plugin)))
        return VS_INCOMPATIBLE;
    if (!plugin) return VS_INVALID;
    try {
        auto state = std::make_unique<Hooks>(factory());
        auto table = detail::table(state.get());
        if (size == session_size) {
            if (table.observe) {
                vs_outcome cleanup{};
                detail::destroy(state.release(), &cleanup);
                return VS_INCOMPATIBLE;
            }
            table.struct_size = session_size;
        }
        std::memcpy(plugin, &table, table.struct_size);
        (void)state.release();
        return VS_OK;
    } catch (const Error& error) {
        return error.status();
    } catch (...) {
        return VS_FAILED;
    }
}

#define STREAMING_PLUGIN(factory)                                                        \
    extern "C" VS_EXPORT vs_status streaming_plugin_v1(                                   \
        std::uint32_t abi, std::size_t size, vs_plugin* plugin) {                         \
        return ::streaming::publish(abi, size, plugin, [] { return (factory)(); });      \
    }

struct Warning {
    std::string warning;
    std::string reason;
    std::string outcome;
    std::optional<std::uint64_t> audit_id;
};
using WarningSink = std::function<void(const Warning&)>;

namespace detail {
struct Callbacks {
    WarningSink sink;
    Service service;

    void warn(const char* operation, const Outcome& outcome,
              const WarningSink* alternate = nullptr) const noexcept {
        const auto& destination = alternate && *alternate ? *alternate : sink;
        if (!destination || outcome.action == Action::Fulfilled) return;
        try {
            destination({operation, outcome.reason, outcome.effect, outcome.audit_id});
        } catch (...) {
            // Diagnostics must not replace the operation result.
        }
    }

    Outcome check(const char* operation, vs_status status, const vs_outcome& out) const {
        auto result = out.action == VS_PENDING
            ? Outcome{Action::Failure, vs_status_message(status),
                      "The host skips this plugin operation", receipt(out)}
            : decode(out);
        warn(operation, result);
        if (status != VS_OK)
            throw Error(status, std::move(result.reason), std::move(result.effect), result.audit_id);
        return result;
    }
};
} // namespace detail

class Plugin;

class Host {
public:
    explicit Host(WarningSink sink = {}, Service service = {})
        : callbacks_(std::make_shared<detail::Callbacks>(
              detail::Callbacks{std::move(sink), std::move(service)})) {
        if (vs_abi_version() != VS_ABI_VERSION)
            callbacks_->check("portable.abi", VS_INCOMPATIBLE, {});
    }

    Host(const Host&) noexcept = default;
    Host& operator=(const Host&) noexcept = default;

    [[nodiscard]] Plugin load(std::string_view absolute_path) const;
    // Pass {} to send rollback warnings to the host sink. A dedicated
    // callback receives only rollback, never the primary startup error.
    [[nodiscard]] Plugin load(std::string_view absolute_path, const WarningSink& on_rollback) const;
    [[nodiscard]] Plugin create(vs_entry_fn factory, const WarningSink& on_rollback = {}) const;
    [[nodiscard]] Plugin attach(Hooks hooks) const;

    // A linked C or JNI factory can hand off its table here. On success
    // the table is cleared. On failure its owner still owes destruction.
    [[nodiscard]] Plugin attach_raw(vs_plugin& table) const;

private:
    Plugin finish_open(vs_status status, vs_host* host, const vs_outcome& rollback,
                       const WarningSink& on_rollback) const;
    std::shared_ptr<detail::Callbacks> callbacks_;
};

// One instance per handle. Serialize calls, moves and close. A Plugin keeps
// its host callbacks alive even if the original Host has gone out of scope.
class Plugin {
public:
    Plugin(const Plugin&) = delete;
    Plugin& operator=(const Plugin&) = delete;
    Plugin(Plugin&& other) noexcept
        : host_(std::exchange(other.host_, nullptr)), callbacks_(std::move(other.callbacks_)) {}
    Plugin& operator=(Plugin&& other) noexcept {
        if (this != &other) {
            close();
            host_ = std::exchange(other.host_, nullptr);
            callbacks_ = std::move(other.callbacks_);
        }
        return *this;
    }
    ~Plugin() { close(); }

    Capabilities capabilities() const {
        const Call call(*this);
        const auto bits = vs_capabilities(host_);
        return {(bits & VS_CAP_PREPARE) != 0, (bits & VS_CAP_EVENT) != 0,
                (bits & VS_CAP_INVOKE) != 0, (bits & VS_CAP_OBSERVE) != 0};
    }

    Outcome observe(const StreamInfo& stream, const MediaView& view) const {
        const Call call(*this);
        const auto input = detail::encode(stream);
        std::array<vs_plane, VS_MAX_PLANES> planes{};
        const auto media = detail::encode(view, planes);
        vs_outcome out{};
        const auto status = vs_observe(host_, &input, &media, &out);
        return callbacks_->check("media.observe", status, out);
    }

    Reply<StreamPlan> prepare_with_outcome(const StreamInfo& stream) const {
        const Call call(*this);
        const auto input = detail::encode(stream);
        const auto services = service_table();
        vs_plan plan{};
        vs_outcome out{};
        const auto status = vs_prepare(host_, services.invoke ? &services : nullptr, &input, &plan, &out);
        auto outcome = callbacks_->check("session.prepare", status, out);
        return {detail::decode(plan, outcome.audit_id), std::move(outcome)};
    }

    StreamPlan prepare(const StreamInfo& stream) const {
        return prepare_with_outcome(stream).value;
    }

    Outcome event(const StreamInfo& stream, Phase phase) const {
        const Call call(*this);
        const auto input = detail::encode(stream);
        const auto services = service_table();
        vs_outcome out{};
        const auto status = vs_event(host_, services.invoke ? &services : nullptr, &input,
                                     static_cast<std::uint32_t>(phase), &out);
        return callbacks_->check("session.event", status, out);
    }

    Reply<Bytes> invoke(const Request& request, std::size_t capacity = VS_MAX_BYTES) const {
        const Call call(*this);
        try {
            auto reply = detail::request(request, capacity, [&](auto... args) {
                return vs_invoke(host_, args...);
            });
            callbacks_->warn("service.invoke", reply.outcome);
            return reply;
        } catch (const Error& error) {
            callbacks_->warn("service.invoke", error.outcome());
            throw;
        }
    }

    vs_status close() noexcept {
        if (!host_) return VS_OK;
        if (dispatching_) return VS_BUSY;
        vs_outcome out{};
        const auto status = vs_close(std::exchange(host_, nullptr), &out);
        try {
            callbacks_->check("plugin.cleanup", status, out);
        } catch (...) {
            // Cleanup consumes the handle even when a provider fails.
        }
        callbacks_.reset();
        return status;
    }

private:
    friend class Host;
    Plugin(vs_host* host, std::shared_ptr<detail::Callbacks> callbacks) noexcept
        : host_(host), callbacks_(std::move(callbacks)) {}

    // Protect the handle and callbacks if a service or diagnostic sink
    // accidentally reenters. The owner still serializes across threads.
    class Call {
    public:
        explicit Call(const Plugin& plugin) : plugin_(plugin) {
            if (!plugin.host_)
                throw Error(VS_UNAVAILABLE, "The plugin was closed", "The request was not dispatched");
            if (plugin.dispatching_)
                throw Error(VS_BUSY, "The plugin is in a callback", "The nested call was skipped");
            plugin.dispatching_ = true;
        }
        ~Call() { plugin_.dispatching_ = false; }
        Call(const Call&) = delete;
        Call& operator=(const Call&) = delete;

    private:
        const Plugin& plugin_;
    };

    vs_services service_table() const noexcept {
        return {&callbacks_->service, callbacks_->service ? detail::invoke : nullptr};
    }

    vs_host* host_;
    std::shared_ptr<detail::Callbacks> callbacks_;
    mutable bool dispatching_ = false;
};

inline Plugin Host::load(std::string_view absolute_path) const {
    vs_host* host = nullptr;
    const auto status = absolute_path.find('\0') == std::string_view::npos
        ? vs_open(std::string(absolute_path).c_str(), &host) : VS_INVALID;
    if (status != VS_OK) callbacks_->check("plugin.open", status, {});
    return Plugin(host, callbacks_);
}

inline Plugin Host::load(std::string_view absolute_path, const WarningSink& on_rollback) const {
    vs_host* host = nullptr;
    vs_outcome rollback{};
    const auto status = absolute_path.find('\0') == std::string_view::npos
        ? vs_open_with_rollback(std::string(absolute_path).c_str(), &host, &rollback) : VS_INVALID;
    return finish_open(status, host, rollback, on_rollback);
}

inline Plugin Host::create(vs_entry_fn factory, const WarningSink& on_rollback) const {
    vs_host* host = nullptr;
    vs_outcome rollback{};
    const auto status = vs_create(factory, &host, &rollback);
    return finish_open(status, host, rollback, on_rollback);
}

inline Plugin Host::finish_open(vs_status status, vs_host* host, const vs_outcome& rollback,
                                const WarningSink& on_rollback) const {
    if (status != VS_OK) {
        if (rollback.action != VS_PENDING && rollback.action != VS_FULFILLED) {
            try {
                callbacks_->warn("plugin.rollback", detail::decode(rollback), &on_rollback);
            } catch (...) {
                // Diagnostic allocation cannot replace the startup failure.
            }
        }
        callbacks_->check("plugin.open", status, {});
    }
    return Plugin(host, callbacks_);
}

inline Plugin Host::attach_raw(vs_plugin& table) const {
    vs_host* host = nullptr;
    const auto status = vs_attach(&table, &host);
    if (status != VS_OK) callbacks_->check("plugin.attach", status, {});
    table = {};
    return Plugin(host, callbacks_);
}

inline Plugin Host::attach(Hooks hooks) const {
    auto state = std::make_unique<Hooks>(std::move(hooks));
    auto table = detail::table(state.get());
    try {
        auto plugin = attach_raw(table);
        (void)state.release();
        return plugin;
    } catch (...) {
        // Rejection leaves this wrapper responsible for the instance.
        // Rollback did not pass through the runtime's diagnostic validator.
        vs_outcome cleanup{};
        if (detail::destroy(state.release(), &cleanup) != VS_OK || cleanup.action != VS_FULFILLED) {
            try {
                Outcome failed{Action::Failure, "Could not confirm plugin rollback",
                               "The original attachment error is preserved", detail::receipt(cleanup)};
                callbacks_->warn("plugin.rollback", failed);
            } catch (...) {
                // Diagnostic allocation is also best effort.
            }
        }
        throw;
    }
}

} // namespace streaming

#endif
