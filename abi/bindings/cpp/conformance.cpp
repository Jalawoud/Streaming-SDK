#include "streaming.hpp"

#include <algorithm>
#include <array>
#include <cstdlib>
#include <fstream>
#include <future>
#include <iostream>
#include <type_traits>

namespace {
using streaming::Endpoint;
using streaming::Error;

static_assert(!std::is_move_constructible_v<Endpoint>);
static_assert(!std::is_copy_constructible_v<Endpoint>);

void require(bool ok, const char* message) {
    if (!ok) throw std::runtime_error(message);
}

template <class F> Error rejects(F action, std::int32_t status = 0) {
    try {
        action();
    } catch (const Error& e) {
        require(e.status() != STREAMING_OK && (!status || e.status() == status), "wrong status");
        require(!e.message().empty(), "missing diagnostic");
        return e;
    }
    throw std::runtime_error("expected SDK error");
}

void test_bridge() {
    require(streaming::abi_version() == STREAMING_ABI_V1, "wrong C ABI version");
    streaming::detail::Output missing;
    const auto fallback = rejects([&] { missing.check(STREAMING_BUSY); }, STREAMING_BUSY);
    require(!fallback.message().empty(), "missing status fallback");
    streaming::detail::Output duplicate;
    duplicate.write(&duplicate, {});
    duplicate.write(&duplicate, {});
    rejects([&] { duplicate.check(STREAMING_OK); }, STREAMING_FAILED);

    auto token = std::make_shared<int>(42);
    std::weak_ptr<int> lifetime = token;
    Endpoint* current = nullptr;
    streaming::Peer peer = [token, &current](std::string_view method, std::string_view input) {
        require(method == "invoke", "wrong callback");
        if (input == "failure") throw Error(STREAMING_INVALID, "bad request");
        if (input == "empty") throw Error(STREAMING_UNSUPPORTED, "");
        if (input == "embedded") throw Error(STREAMING_FAILED, std::string("a\0b", 3));
        if (input == "exception") throw std::runtime_error("internal details");
        if (input == "again") return current->call("echo", "nested");
        if (input == "close") current->close();
        return std::to_string(*token) + std::string(input);
    };
    token.reset();
    rejects([&] { Endpoint unknown("unknown", {}, peer); });
    {
        Endpoint endpoint(STREAMING_DOMAIN_BRIDGE, "{}", std::move(peer));
        peer = {};
        current = &endpoint;
        require(!lifetime.expired(), "premature callback destruction");
        const std::string data("\0\xff\x2a", 3);
        require(endpoint.call("echo").empty(), "empty payload");
        require(endpoint.call("echo", data) == data, "binary echo");
        require(endpoint.call("invoke", data) == "42" + data, "binary peer");
        rejects([&] { endpoint.call("missing"); }, STREAMING_UNSUPPORTED);
        const auto failure = rejects([&] { endpoint.call("invoke", "failure"); }, STREAMING_INVALID);
        require(failure.message() == "bad request", "lost peer diagnostic");
        try {
            endpoint.call("invoke", "empty");
            throw std::runtime_error("missing failure for an empty diagnostic");
        } catch (const Error& e) {
            require(e.status() == STREAMING_UNSUPPORTED && e.message().empty(),
                    "explicit empty diagnostic replaced");
        }
        const auto embedded = rejects([&] { endpoint.call("invoke", "embedded"); }, STREAMING_FAILED);
        require(embedded.message() == std::string("a\0b", 3), "truncated peer diagnostic");
        const auto exception = rejects([&] { endpoint.call("invoke", "exception"); }, STREAMING_FAILED);
        require(exception.message().find("internal details") == std::string::npos, "exception leaked");
        rejects([&] { endpoint.call("invoke", "again"); }, STREAMING_BUSY);
        rejects([&] { endpoint.call("invoke", "close"); }, STREAMING_BUSY);
        bool rejected = false;
        std::thread wrong_thread([&] {
            try {
                endpoint.call("echo", data);
            } catch (const Error& e) {
                rejected = e.status() == STREAMING_INVALID;
            }
        });
        wrong_thread.join();
        require(rejected, "thread affinity");
        require(endpoint.call("invoke", "next") == "42next", "recovery");
    }
    require(lifetime.expired(), "peer leaked after automatic close or failed open");
    Endpoint endpoint("bridge");
    require(endpoint.call("domains").find("\"bridge\"") != std::string::npos, "domain discovery");
    rejects([&] { endpoint.call("invoke"); }, STREAMING_UNSUPPORTED);
    endpoint.close();
    endpoint.close();
    rejects([&] { endpoint.call("echo"); }, STREAMING_INVALID);
}

void test_resources() {
    using streaming::service;
    using streaming::view_bytes;
    using streaming::with_native_view;
    const std::string data("\0\xff\x2a", 3);
    Endpoint endpoint("bridge", {}, [&](std::string_view method, std::string_view input) {
        require(view_bytes("payload") == input, "borrowed bytes");
        with_native_view("payload", "bytes", [&](const void* ptr, std::size_t len) {
            require(std::string_view(static_cast<const char*>(ptr), len) == input, "native view");
        });
        rejects([] { with_native_view("payload", "wrong", [](const void*, std::size_t) {}); },
                STREAMING_UNSUPPORTED);
        if (input == "fail") throw Error(STREAMING_FAILED, "peer rejected");
        if (method == "borrow") {
            rejects([] { service("echo"); }, STREAMING_UNSUPPORTED);
            return view_bytes("payload");
        }
        require(method == "scoped", "unexpected method");
        rejects([] { service("unknown"); }, STREAMING_UNSUPPORTED);
        std::async(std::launch::async, [] {
            rejects([] { view_bytes("payload"); }, STREAMING_UNSUPPORTED);
            rejects([] { service("echo"); }, STREAMING_UNSUPPORTED);
        }).get();
        return service("echo", data + std::string(input));
    });

    endpoint.bind_bytes("blob", data);
    require(endpoint.call("resource", "blob") == "3", "binary resource");
    auto buffer = std::make_shared<const std::string>("changed");
    std::weak_ptr<const std::string> lifetime = buffer;
    rejects([&] { endpoint.bind_native("blob", "bad kind", buffer, 0); }, STREAMING_INVALID);
    require(endpoint.call("resource", "blob") == "3", "failed replacement changed slot");
    rejects([&] { endpoint.bind_native("blob", "bytes", nullptr, 1); }, STREAMING_INVALID);
    endpoint.bind_native("blob", "bytes", std::shared_ptr<const void>(buffer, buffer->data()), buffer->size());
    buffer.reset();
    require(!lifetime.expired() && endpoint.call("resource", "blob") == "7", "replacement owner");
    endpoint.unbind("blob");
    require(lifetime.expired(), "unbind did not release owner");
    rejects([&] { endpoint.call("resource", "blob"); }, STREAMING_INVALID);
    endpoint.bind_bytes("blob", {});
    require(endpoint.call("resource", "blob") == "0", "empty bytes");
    require(endpoint.call("borrow", data) == data, "borrow method");
    require(endpoint.call("borrow", {}).empty(), "empty borrow");
    rejects([&] { endpoint.call("scoped", "fail"); }, STREAMING_FAILED);
    rejects([] { service("echo"); }, STREAMING_UNSUPPORTED);
    rejects([] { view_bytes("payload"); }, STREAMING_UNSUPPORTED);
    require(endpoint.call("scoped", data) == data + data, "scoped service recovery");
    rejects([] { service("echo"); }, STREAMING_UNSUPPORTED);
    rejects([] { view_bytes("payload"); }, STREAMING_UNSUPPORTED);
    buffer = std::make_shared<const std::string>("opaque");
    lifetime = buffer;
    endpoint.bind_native("blob", "test/opaque", std::move(buffer), 0);
    require(!lifetime.expired(), "premature opaque owner release");
    endpoint.close();
    require(lifetime.expired(), "leaked opaque owner");
    rejects([&] { endpoint.unbind("blob"); }, STREAMING_INVALID);

    // Exercise the resource context's lifetime callbacks independently of
    // bridge, which releases synchronous lookups immediately.
    using Owner = streaming::detail::Pin<std::shared_ptr<const void>>;
    buffer = std::make_shared<const std::string>("pin");
    lifetime = buffer;
    auto* context = new Owner(std::move(buffer));
    Owner::retain(context);
    Owner::release(context);
    require(!lifetime.expired(), "in-flight owner was lost");
    std::async(std::launch::async, Owner::release, context).get();
    require(lifetime.expired(), "worker release leaked owner");
}

void test_shared() {
    const std::string data("\0\xff\x2a", 3);
    Endpoint source("bridge");
    source.call("set", data);
    rejects([&] { source.share("unknown"); }, STREAMING_UNSUPPORTED);
    Endpoint other("bridge", {}, {}, {source.share("store")});
    require(other.call("get") == data, "shared value");
    require(Endpoint("bridge").call("get").empty(), "implicit sharing");
    {
        auto store = source.share("store");
        rejects([&] { Endpoint duplicate("bridge", {}, {}, {store, store}); }, STREAMING_INVALID);
        std::vector<streaming::Shared> services{store};
        while (services.size() < 65) services.push_back(Endpoint("bridge").share("runtime"));
        require(Endpoint("bridge", {}, {}, services).call("get") == data, "full service list");
        services.push_back(Endpoint("bridge").share("runtime"));
        rejects([&] { Endpoint overflow("bridge", {}, {}, services); }, STREAMING_INVALID);
        std::async(std::launch::async, [store, data] {
            Endpoint worker("bridge", {}, {}, {store});
            require(worker.call("get") == data, "cross-thread open");
            worker.call("set", "updated");
        }).get();
        require(source.call("get") == "updated", "worker write");
    }
    source.close();
    rejects([&] { source.share("store"); }, STREAMING_INVALID);
    require(other.call("get") == "updated", "shared owner released too soon");
    std::async(std::launch::async, [store = other.share("store")] {
        Endpoint worker("bridge", {}, {}, {store});
        worker.call("set", "last");
    }).get();
    require(other.call("get") == "last", "shared state after original close");
}

void test_present() {
    using streaming::PresentNext;
    using streaming::present;
    PresentNext saved;
    int calls = 0;
    const auto submit = [&] {
        ++calls;
        require(saved() == STREAMING_PRESENT_USED, "recursive submission");
        return STREAMING_PRESENT_ACCEPTED;
    };
    const auto hook = [&](PresentNext next) {
        saved = next;
        require(std::async(std::launch::async, next).get() == STREAMING_PRESENT_INVALID,
                "foreign thread continuation");
        const auto status = next();
        require(next() == STREAMING_PRESENT_USED, "duplicate submission");
        return status;
    };
    require(present(hook, submit) == STREAMING_PRESENT_ACCEPTED && calls == 1, "present once");
    require(saved() == STREAMING_PRESENT_INVALID, "expired continuation");
    require(present([](PresentNext) { return STREAMING_PRESENT_SKIPPED; }, submit) ==
                STREAMING_PRESENT_SKIPPED && calls == 1,
            "skipped frame");
    require(present(hook, [] { return -77; }) == -77, "downstream error lost");
    require(present(hook, [] { return 2; }) == STREAMING_PRESENT_INVALID, "invalid status");
    require(present(hook, []() -> int { throw std::runtime_error("downstream"); }) ==
                STREAMING_PRESENT_FAILED,
            "downstream exception");
    require(present([&](PresentNext next) -> int {
                saved = next;
                throw std::runtime_error("hook");
            }, submit) == STREAMING_PRESENT_FAILED,
            "hook exception");
    require(saved() == STREAMING_PRESENT_INVALID && calls == 1, "exception left token active");
    require(present(hook, submit) == STREAMING_PRESENT_ACCEPTED && calls == 2, "present recovery");
}

std::string vector_bytes(std::string_view field) {
    if (field == "@empty") return {};
    if (field.substr(0, 5) != "@hex:") return std::string(field);
    field.remove_prefix(5);
    require(!field.empty() && field.size() % 2 == 0, "invalid hex length");
    constexpr std::string_view digits = "0123456789abcdef";
    std::string result;
    for (std::size_t i = 0; i < field.size(); i += 2) {
        auto hi = digits.find(field[i]), lo = digits.find(field[i+1]);
        require(hi < 16 && lo < 16, "invalid hex digit");
        result.push_back(static_cast<char>(hi*16 + lo));
    }
    return result;
}

void test_vectors(const char* path) {
    std::ifstream file(path, std::ios::binary);
    require(file.is_open(), "cannot open STREAMING_VECTORS");
    std::size_t line_number = 0, count = 0;
    std::string line;
    while (std::getline(file, line)) {
        ++line_number;
        if (!line.empty() && line.back() == '\r') line.pop_back();
        if (line.empty()) continue;
        try {
            std::array<std::string_view, 5> fields;
            std::string_view rest(line);
            for (std::size_t i = 0; i < fields.size(); ++i) {
                const auto end = rest.find('\t');
                require((end == rest.npos) == (i == fields.size() - 1), "expected five fields");
                fields[i] = rest.substr(0, end);
                require(!fields[i].empty() &&
                            std::all_of(fields[i].begin(), fields[i].end(),
                                        [](char c) { return static_cast<unsigned char>(c) <= 127; }),
                        "expected nonempty ASCII field");
                if (end != rest.npos) rest.remove_prefix(end + 1);
            }
            const auto& [domain, config, method, input, expected] = fields;
            Endpoint endpoint(domain, config);
            require(endpoint.call(method, vector_bytes(input)) == vector_bytes(expected), "reply bytes differ");
            endpoint.close();
            ++count;
        } catch (const std::exception& e) {
            throw std::runtime_error(std::string(path) + ":" + std::to_string(line_number) + ": " + e.what());
        }
    }
    require(file.eof() && !file.bad(), "cannot read STREAMING_VECTORS");
    require(count != 0, "empty STREAMING_VECTORS");
    std::cout << "Passed " << count << " SDK vectors\n";
}

void test_state() {
    Endpoint state("state", "{}");
    require(state.call("files.write", R"({"area":"temporary","name":"x","data":[0,255,42]})") == "null",
            "file write");
    rejects([&] { state.call("files.read", R"({"area":"temporary","name":"../x"})"); });
    require(state.call("files.read", R"({"area":"temporary","name":"x"})") == "[0,255,42]",
            "file read after rejection");
    state.close();
    if (const auto* path = std::getenv("STREAMING_VECTORS")) test_vectors(path);
}
} // namespace

int main(int argc, char** argv) {
    try {
        require(argc == 2, "expected bridge or state");
        const std::string_view test(argv[1]);
        if (test == "bridge") {
            test_bridge();
            test_resources();
            test_shared();
            test_present();
        }
        else if (test == "state") test_state();
        else throw std::runtime_error("unknown test");
    } catch (const std::exception& e) {
        std::cerr << e.what() << '\n';
        return 1;
    }
}
