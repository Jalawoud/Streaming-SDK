#include <streaming.hpp>
#include <future>

extern "C" int log_from_cpp() noexcept {
    try {
        streaming::Endpoint owner("logs", R"({"owner":"cpp"})");
        auto logger = owner.share("logger");
        owner.close();
        std::async(std::launch::async, [logger] {
            streaming::Endpoint worker("logs", {}, {}, {logger});
            worker.call("record", R"({"warning":"No display","operation":"capture",)"
                                  R"("reason":"Unavailable","action":"UseFallback",)"
                                  R"("outcome":"Switched","audit_id":41})");
        }).get();
        return STREAMING_OK;
    } catch (const streaming::Error& error) {
        return error.status();
    } catch (...) {
        return STREAMING_PANIC;
    }
}
