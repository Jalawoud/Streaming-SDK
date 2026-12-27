#ifndef STREAMING_SDK_CPP_HPP
#define STREAMING_SDK_CPP_HPP

#include <atomic>
#include <cstdint>
#include <exception>
#include <functional>
#include <memory>
#include <stdexcept>
#include <streaming_sdk.h>
#include <streaming_catalog.h>
#include <string>
#include <string_view>
#include <thread>
#include <utility>
#include <vector>

namespace streaming {

inline std::uint32_t abi_version() noexcept { return streaming_abi_version(); }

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

    std::string result(std::int32_t status) {
        check(status);
        if (!received) throw Error(STREAMING_FAILED, "missing SDK reply");
        return std::move(value);
    }

    void check(std::int32_t status) {
        if (failure) std::rethrow_exception(failure);
        if (status != STREAMING_OK) {
            throw Error(status,
                        received ? std::move(value) : "SDK operation failed without a diagnostic");
        }
    }
};

// Each registration holds its own reference until the SDK releases it,
// even if that happens on a worker thread after close.
template <class T> struct Pin {
    explicit Pin(T v) : value(std::move(v)) {}

    std::atomic_size_t refs{1};
    const T value;

    static void retain(void* context) noexcept {
        static_cast<Pin*>(context)->refs.fetch_add(1, std::memory_order_relaxed);
    }

    static void release(void* context) noexcept {
        auto* self = static_cast<Pin*>(context);
        if (self && self->refs.fetch_sub(1, std::memory_order_acq_rel) == 1) delete self;
    }
};

inline std::int32_t invoke(void* context, streaming_bytes method, streaming_bytes input,
                           streaming_write write, void* writer) noexcept {
    try {
        const auto result = static_cast<Pin<Peer>*>(context)->value(view(method), view(input));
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
} // namespace detail

// Borrow only during this callback. Never keep, transfer, or close the view.
template <class F> void with_native_view(std::string_view name, std::string_view kind, F&& use) {
    streaming_view view{};
    const auto status = streaming_view_v1(detail::bytes(name), detail::bytes(kind), &view);
    if (status != STREAMING_OK) throw Error(status, "native view unavailable");
    std::forward<F>(use)(view.address, view.len);
}

inline std::string view_bytes(std::string_view name) {
    std::string result;
    with_native_view(name, "bytes", [&](const void* data, std::size_t size) {
        if (size) result.assign(static_cast<const char*>(data), size);
    });
    return result;
}

inline std::string service(std::string_view method, std::string_view input = {}) {
    detail::Output out;
    return out.result(
        streaming_service_v1(detail::bytes(method), detail::bytes(input), out.write, &out));
}

// Copy this capability to a worker to open a new endpoint on that thread.
class Shared final {
    friend class Endpoint;
    explicit Shared(streaming_shared* handle) : handle_(handle, streaming_release_shared_v1) {}
    std::shared_ptr<streaming_shared> handle_;
};

// An endpoint lives on the opening thread. Keep it alive throughout all calls,
// including callbacks. The SDK may invoke the peer on multiple threads.
class Endpoint final {
public:
    explicit Endpoint(std::string_view domain, std::string_view config = {}, Peer peer = {},
                      std::vector<Shared> services = {}) {
        if (abi_version() != STREAMING_ABI_V1)
            throw Error(STREAMING_UNSUPPORTED, "incompatible streaming ABI");

        using Context = detail::Pin<Peer>;
        std::unique_ptr<Context, decltype(&Context::release)> context(
            peer ? new Context(std::move(peer)) : nullptr, Context::release);
        const streaming_peer table{STREAMING_ABI_V1, sizeof(streaming_peer), context.get(),
                                   detail::invoke,   Context::retain,        Context::release};
        detail::Output out;
        const auto* callbacks = context ? &table : nullptr;
        if (services.empty()) {
            out.check(streaming_open_v1(detail::bytes(domain), detail::bytes(config), callbacks,
                                        &handle_, out.write, &out));
        } else {
            if (services.size() > 65) throw Error(STREAMING_INVALID, "too many shared services");
            std::vector<const streaming_shared*> handles;
            handles.reserve(services.size());
            for (const auto& service : services) {
                if (!service.handle_) throw Error(STREAMING_INVALID, "empty service capability");
                handles.push_back(service.handle_.get());
            }
            out.check(streaming_open_shared_v1(detail::bytes(domain), detail::bytes(config), callbacks,
                                               handles.data(), handles.size(), &handle_, out.write,
                                               &out));
        }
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
        detail::Output out;
        return out.result(
            streaming_call_v1(live(), detail::bytes(method), detail::bytes(input), out.write, &out));
    }

    Shared share(std::string_view name) {
        streaming_shared* handle = nullptr;
        detail::Output out;
        out.check(streaming_share_v1(live(), detail::bytes(name), &handle, out.write, &out));
        if (!handle) throw Error(STREAMING_FAILED, "SDK returned a null service");
        return Shared(handle);
    }

    // Trusted native integrations only. A shared_ptr alias can pin an owner
    // while pointing at its table, device handle, or immutable buffer.
    void bind_native(std::string_view name, std::string_view kind, std::shared_ptr<const void> resource,
                     std::size_t len) {
        if (!resource || resource.use_count() == 0)
            throw Error(STREAMING_INVALID, "missing resource owner");
        using Owner = detail::Pin<std::shared_ptr<const void>>;
        std::unique_ptr<Owner, decltype(&Owner::release)> owner(new Owner(std::move(resource)),
                                                                Owner::release);
        const streaming_resource table{STREAMING_ABI_V1,
                                       sizeof(streaming_resource),
                                       detail::bytes(kind),
                                       owner->value.get(),
                                       len,
                                       owner.get(),
                                       Owner::retain,
                                       Owner::release};
        bind(name, &table);
    }

    void bind_bytes(std::string_view name, std::string_view contents) {
        auto owner = std::make_shared<const std::string>(contents);
        bind_native(name, "bytes", std::shared_ptr<const void>(owner, owner->data()), owner->size());
    }

    void unbind(std::string_view name) { bind(name, nullptr); }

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

    void bind(std::string_view name, const streaming_resource* table) {
        detail::Output out;
        out.check(streaming_bind_v1(live(), detail::bytes(name), table, out.write, &out));
    }

    streaming_endpoint* live() const {
        check_thread();
        if (!handle_) throw Error(STREAMING_INVALID, "endpoint is closed");
        return handle_;
    }

    void check_thread() const {
        if (owner_ != std::this_thread::get_id())
            throw Error(STREAMING_INVALID, "endpoint belongs to another thread");
    }
};

// Both callbacks run synchronously. The frame stays with the application.
using PresentNext = std::function<std::int32_t()>;
using PresentHook = std::function<std::int32_t(PresentNext)>;

inline std::int32_t present(const PresentHook& hook, const PresentNext& downstream) noexcept {
    if (!hook || !downstream) return STREAMING_PRESENT_INVALID;
    struct Call {
        const PresentHook& hook;
        const PresentNext& downstream;
    } call{hook, downstream};

    const auto apply = [](void* context, streaming_present_next next,
                          void* token) noexcept -> std::int32_t {
        try {
            // Only this stack frame holds a strong reference. No saved copy
            // of the callable can reach a token once the hook has returned.
            struct Borrow {
                streaming_present_next next;
                void* token;
            };
            const auto scope = std::make_shared<Borrow>(Borrow{next, token});
            return static_cast<Call*>(context)->hook(
                [weak = std::weak_ptr<Borrow>(scope),
                 owner = std::this_thread::get_id()]() noexcept -> std::int32_t {
                    if (owner != std::this_thread::get_id()) return STREAMING_PRESENT_INVALID;
                    const auto borrow = weak.lock();
                    if (!borrow) return STREAMING_PRESENT_INVALID;
                    return borrow->next(borrow->token);
                });
        } catch (...) {
            return STREAMING_PRESENT_FAILED;
        }
    };
    const auto submit = [](void* context) noexcept -> std::int32_t {
        try {
            return static_cast<Call*>(context)->downstream();
        } catch (...) {
            return STREAMING_PRESENT_FAILED;
        }
    };
    return streaming_present_v1(apply, &call, submit, &call);
}
} // namespace streaming
#endif
