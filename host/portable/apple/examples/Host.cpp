// Pass the absolute path of a trusted controller plugin as the sole argument.
#include <streaming_portable.hpp>
#include <iostream>

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    using namespace streaming;
    Host host([](const Warning &warning) {
        std::cerr << warning.reason << " " << warning.outcome;
        if (warning.audit_id) std::cerr << " audit=" << *warning.audit_id;
        std::cerr << '\n';
    });
    try {
        auto plugin = host.load(argv[1], {});
        StreamInfo stream;
        stream.session_id = 1;
        stream.generation = 1;
        stream.controller = true;
        const auto plan = plugin.prepare(stream);
        if (plan.stick_deadzone) std::cout << "Deadzone " << *plan.stick_deadzone << '\n';
        return 0;
    } catch (const Error &error) {
        std::cerr << error.what() << '\n';
        return 1;
    }
}
