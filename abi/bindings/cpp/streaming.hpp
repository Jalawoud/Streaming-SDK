#ifndef STREAMING_SDK_CPP_HPP
#define STREAMING_SDK_CPP_HPP

#include <atomic>
#include <cstdint>
#include <exception>
#include <functional>
#include <memory>
#include <stdexcept>
#include <streaming.h>
#include <string>
#include <string_view>
#include <thread>
#include <utility>

namespace streaming {

// Use explicit lengths for binary strings. Both views expire when the callback returns.
using Peer = std::function<std::string(std::string_view method, std::string_view input)>;

class Error : public std::runtime_error {
public:
    Error(std::int32_t status, std::string message)
        : std::runtime_error(message), status_(status == STREAMING_OK ? STREAMING_FAILED : status),
          message_(std::move(message)) {}

    std::int32_t status() const noexcept { return status_; }
    const std::string& message() const noexcept { return message_; }

private:
    std::int32_t status_;
    std::string message_;
};

namespace detail {
inline streaming_bytes bytes(std::string_view s) noexcept {
    return {reinterpret_cast<const std::uint8_t*>(s.data()), s.size()};
}

inline std::string_view view(streaming_bytes b) noexcept {
    return b.len ? std::string_view(reinterpret_cast<const char*>(b.data), b.len) : std::string_view{};
}

// Do not let allocation failures unwind through the C writer.
struct Output {
    std::string value;
    std::exception_ptr failure;
    bool received = false;

    static void write(void* context, streaming_bytes bytes) noexcept {
        auto& out = *static_cast<Output*>(context);
        try {
            if (out.received) throw Error(STREAMING_FAILED, "duplicate SDK reply");
            out.received = true;
            out.value = view(bytes);
        } catch (...) {
            out.failure = std::current_exception();
        }
    }

    void check(std::int32_t status) {
        if (failure) std::rethrow_exception(failure);
        if (status != STREAMING_OK) {
            throw Error(status,
                        value.empty() ? "SDK operation failed without a diagnostic" : std::move(value));
        }
    }
};

struct Context {
    explicit Context(Peer p) : peer(std::move(p)) {}

    std::atomic_size_t refs{1};
    const Peer peer;

    static void retain(void* context) noexcept {
        static_cast<Context*>(context)->refs.fetch_add(1, std::memory_order_relaxed);
    }

    static void release(void* context) noexcept {
        auto* self = static_cast<Context*>(context);
        if (self && self->refs.fetch_sub(1, std::memory_order_acq_rel) == 1) delete self;
    }

    static std::int32_t invoke(void* context, streaming_bytes method, streaming_bytes input,
                               streaming_write write, void* writer) noexcept {
        try {
            const auto result = static_cast<Context*>(context)->peer(view(method), view(input));
            write(writer, bytes(result));
            return STREAMING_OK;
        } catch (const Error& e) {
            write(writer, bytes(e.message()));
            return e.status();
        } catch (...) {
            // Only deliberate SDK errors carry text across the module boundary.
            write(writer, bytes("C++ peer threw an exception"));
            return STREAMING_FAILED;
        }
    }
};
} // namespace detail

// An endpoint lives on the opening thread. Keep it alive throughout all calls,
// including callbacks. The SDK may invoke the peer on multiple threads.
class Endpoint final {
public:
    explicit Endpoint(std::string_view domain, std::string_view config = {}, Peer peer = {}) {
        if (streaming_abi_version() != STREAMING_ABI_V1)
            throw Error(STREAMING_UNSUPPORTED, "incompatible streaming ABI");

        using Context = detail::Context;
        std::unique_ptr<Context, decltype(&Context::release)> context(
            peer ? new Context(std::move(peer)) : nullptr, Context::release);
        const streaming_peer table{STREAMING_ABI_V1, sizeof(streaming_peer), context.get(),
                                   Context::invoke,  Context::retain,        Context::release};
        detail::Output out;
        const auto status = streaming_open_v1(detail::bytes(domain), detail::bytes(config),
                                              context ? &table : nullptr, &handle_, out.write, &out);
        out.check(status);
        if (!handle_) throw Error(STREAMING_FAILED, "SDK returned a null endpoint");
    }

    Endpoint(const Endpoint&) = delete;
    Endpoint& operator=(const Endpoint&) = delete;
    Endpoint(Endpoint&&) = delete;
    Endpoint& operator=(Endpoint&&) = delete;

    ~Endpoint() noexcept {
        // Destroying from another thread or inside a callback violates the ABI.
        if (!handle_) return;
        if (owner_ != std::this_thread::get_id()) std::terminate();
        // Both statuses consume the handle. Call close() explicitly to observe a panic.
        const auto status = streaming_close_v1(handle_);
        if (status != STREAMING_OK && status != STREAMING_PANIC) std::terminate();
    }

    std::string call(std::string_view method, std::string_view input = {}) {
        check_thread();
        if (!handle_) throw Error(STREAMING_INVALID, "endpoint is closed");
        detail::Output out;
        out.check(
            streaming_call_v1(handle_, detail::bytes(method), detail::bytes(input), out.write, &out));
        if (!out.received) throw Error(STREAMING_FAILED, "missing SDK reply");
        return std::move(out.value);
    }

    void close() {
        check_thread();
        if (!handle_) return;
        const auto status = streaming_close_v1(handle_);
        if (status == STREAMING_OK || status == STREAMING_PANIC) handle_ = nullptr;
        if (status != STREAMING_OK) throw Error(status, "endpoint close failed");
    }

private:
    const std::thread::id owner_ = std::this_thread::get_id();
    streaming_endpoint* handle_ = nullptr;

    void check_thread() const {
        if (owner_ != std::this_thread::get_id())
            throw Error(STREAMING_INVALID, "endpoint belongs to another thread");
    }
};
} // namespace streaming
#endif
