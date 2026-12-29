#include <streaming.hpp>
#include "fixture/slots.h"
#include <atomic>
#include <chrono>
#include <thread>
#include <cassert>
#include <cstdlib>
#include <fstream>
#include <iostream>
#include <iterator>
#include <mutex>
#include <string>
#include <string_view>
#ifdef _WIN32
#include <cstdio>
#include <fcntl.h>
#include <io.h>
#endif

static std::string read_file(const std::string &name) {
    std::ifstream file(name, std::ios::binary);
    assert(file);
    return {std::istreambuf_iterator<char>(file), std::istreambuf_iterator<char>()};
}

static void record(std::string_view method, std::string_view data) {
    static std::mutex writer;
    std::lock_guard<std::mutex> lock(writer);
    std::cout << method << ' ' << data.size() << '\n' << data << std::flush;
}

int main(int argc, char **argv) {
    assert(argc > 2);
#ifdef _WIN32
    assert(_setmode(_fileno(stdin), _O_BINARY) != -1);
    assert(_setmode(_fileno(stdout), _O_BINARY) != -1);
#endif
    std::atomic<int> sequence{0};
    auto peer = [&](std::string_view method, std::string_view data) {
        record(method, data);
        auto reply = read_file("reply" + std::to_string(sequence++));
        if (method == "hooks.enter.wrap") {
            record("hooks.next", streaming::service("hooks.next", data));
        } else if (method == "portable.prepare") {
            auto query = read_file("portable-service");
            if (!query.empty()) record("portable.invoke", streaming::service("portable.invoke", query));
        }
        return reply;
    };
    streaming::Endpoint endpoint(argv[1], read_file("config"),
        std::getenv("STREAMING_TEST_NO_PEER") ? streaming::Peer{} : peer);
    for (std::size_t i = 0; const auto *slot = peer_slot(i); ++i) {
        auto pin = std::shared_ptr<const void>(slot->address, [](const void *) {});
        endpoint.bind_native(slot->name, slot->kind, std::move(pin), slot->length);
    }
    const auto *control = std::getenv("STREAMING_TEST_CONTROL_METHOD");
    std::string ticket = R"({"cancellation":true})";
    const auto *interactive = std::getenv("STREAMING_TEST_INTERACTIVE");
    for (int i = 2; interactive || i < argc; ++i) {
        if (interactive) {
            record("@ready", {});
            int index = std::cin.get();
            if (index == std::char_traits<char>::eof()) break;
            assert(index < argc - 2);
            i = index + 2;
        }
        try {
            const auto *wait = std::getenv("STREAMING_TEST_WAIT_METHOD");
            auto input = read_file("request" + std::to_string(i - 2));
            constexpr std::string_view prefix = "@share.";
            const std::string_view method(argv[i]);
            if (method.substr(0, prefix.size()) == prefix) {
                endpoint.share(method.substr(prefix.size()));
                record(method, {});
                continue;
            }
            if (control && method == control) {
                streaming::Endpoint controller(argv[1], ticket);
                record(argv[i], controller.call(argv[i], input));
                controller.close();
                continue;
            }
            auto result = endpoint.call(argv[i], input);
            if (std::string_view(argv[i]) == "prepare_launch") ticket = result;
            while (wait && std::string_view(argv[i]) == wait && result.empty()) {
                std::this_thread::sleep_for(std::chrono::milliseconds(1));
                result = endpoint.call(argv[i], input);
            }
            record(argv[i], result);
        } catch (const streaming::Error &failure) {
            record(argv[i], failure.message());
            record("!error", std::to_string(failure.status()));
        }
    }
    endpoint.close();
}
