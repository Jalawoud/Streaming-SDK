#include <streaming.hpp>
#include <cassert>
#include <fstream>
#include <iostream>
#include <iterator>
#include <memory>
#include <string>
#include <string_view>

static std::string request(const char *name) {
    std::ifstream file(name, std::ios::binary);
    assert(file);
    return {std::istreambuf_iterator<char>(file), std::istreambuf_iterator<char>()};
}

int main(int argc, char **argv) {
    assert(argc > 2);
    auto path = std::make_shared<const std::string>(argv[1]);
    streaming::Endpoint endpoint("portable", request("config"));
    endpoint.bind_native("module", "portable.library",
                         std::shared_ptr<const void>(path, path->data()), path->size());
    for (int i = 2; i < argc; ++i) {
        std::cout << endpoint.call(argv[i], request(argv[i]));
        if (std::string_view(argv[i]) == "load") {
            endpoint.unbind("module");
            assert(path.use_count() == 2);
        }
    }
    assert(path.use_count() == 1);
    endpoint.close();
}
