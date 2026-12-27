#include <streaming.hpp>
#include <atomic>
#include <cassert>
#include <fstream>
#include <iostream>
#include <iterator>
#include <string>
#include <string_view>

static std::string read_file(const std::string &name) {
    std::ifstream file(name, std::ios::binary);
    assert(file);
    return {std::istreambuf_iterator<char>(file), std::istreambuf_iterator<char>()};
}

static void record(std::string_view method, std::string_view data) {
    std::cout << method << ' ' << data.size() << '\n' << data;
}

int main(int argc, char **argv) {
    assert(argc > 2);
    std::atomic<int> sequence{0};
    auto peer = [&](std::string_view method, std::string_view data) {
        record(method, data);
        auto reply = read_file("reply" + std::to_string(sequence++));
        if (method == "hooks.enter.wrap") {
            record("hooks.next", streaming::service("hooks.next", data));
        }
        return reply;
    };
    streaming::Endpoint endpoint(argv[1], read_file("config"), peer);
    for (int i = 2; i < argc; ++i) {
        record(argv[i], endpoint.call(argv[i], read_file("request" + std::to_string(i - 2))));
    }
    endpoint.close();
}
