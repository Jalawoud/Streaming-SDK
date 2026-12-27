#include <streaming.hpp>
#include <cassert>
#include <fstream>
#include <iostream>
#include <iterator>

static std::string packet(const char* name) {
    std::ifstream input(name);
    assert(input);
    return {std::istreambuf_iterator<char>(input), {}};
}

int main() {
    auto context = std::make_shared<int>(1);
    auto frame = std::make_shared<int>(2);
    bool reject = true;
    streaming::Endpoint ep("hdr", "{}", [&](std::string_view method, std::string_view) {
        if (method == "hdr.authorize") {
            streaming::with_native_view("context", "cuda.context", [&](auto ptr, auto len) {
                assert(ptr == context.get() && !len);
            });
        } else if (method == "hdr.produce") {
            streaming::with_native_view("image", "cuda.rgba8", [](auto ptr, auto len) {
                // Padded CPU storage supplied by the test fixture only.
                assert(len == 1144);
                *static_cast<unsigned char*>(const_cast<void*>(ptr)) = 0x34;
            });
        } else {
            assert(method == "hdr.consume");
            if (reject) throw streaming::Error(STREAMING_FAILED, "output rejected");
            streaming::with_native_view("image", "cuda.rgb10a2", [](auto ptr, auto len) {
                assert(len == 1144);
                std::cout.write(static_cast<const char*>(ptr), 1);
            });
        }
        return std::string("true");
    });
    ep.bind_native("gpu", "cuda.context", context, 0);
    ep.bind_native("work", "cuda.frame", frame, 0);
    auto opened = ep.call("open_in_current_context", packet("private.json"));
    assert(opened.find("\"packed\":false") != std::string::npos);
    ep.unbind("gpu");
    const auto request = packet("frame.json");
    auto failure = ep.call("process_with_output", request);
    assert(failure.find("\"retired\":true") != std::string::npos);
    assert(failure.find("output rejected") == std::string::npos);
    reject = false;
    assert(ep.call("process_with_output", request) == R"({"Ok":{"pending":false}})");
    ep.unbind("work");
    assert(frame.use_count() == 1 && context.use_count() == 2);
    ep.close();
    assert(context.use_count() == 1);
}
