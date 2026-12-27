#include "streaming.hpp"

#include <algorithm>
#include <array>
#include <cstdlib>
#include <fstream>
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
        if (input == "exception") throw std::runtime_error("internal details");
        if (input == "again") return current->call("echo", "nested");
        if (input == "close") current->close();
        return std::to_string(*token) + std::string(input);
    };
    token.reset();
    rejects([&] { Endpoint unknown("unknown", {}, peer); });
    {
        Endpoint endpoint("bridge", "{}", std::move(peer));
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
            require(endpoint.call(method, input) == expected, "reply bytes differ");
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
        if (test == "bridge") test_bridge();
        else if (test == "state") test_state();
        else throw std::runtime_error("unknown test");
    } catch (const std::exception& e) {
        std::cerr << e.what() << '\n';
        return 1;
    }
}
