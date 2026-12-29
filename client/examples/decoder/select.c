// Application-owned selection using a trusted package. Arguments are the
// absolute private data and package directories from test-decoder-policy.py.
#include "plugin_manager.h"
#include <stdio.h>

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    StreamingPluginManager *manager = streaming_plugins_create(
        "org.example.decode", "1.0.0", argv[1], argv[2]);
    if (!manager) return 1;
    const StreamingOpenV1 info = {
        .size = sizeof(info), .width = 1280, .height = 720, .fps = 60, .format = 1,
    };
    StreamingPluginSession *session = streaming_plugins_open(manager, "video-decode/1", &info);
    streaming_plugins_destroy(manager);
    if (!session) return 1;

    int status = 1;
    int32_t index = streaming_plugins_claim(session, "video-decode", 0);
    if (index < 0) goto done;
    const uint32_t both = STREAMING_DECODE_SOFTWARE | STREAMING_DECODE_HARDWARE;
    // The example prefers software below 60 million pixels per second,
    // but respects a host that only permits a hardware candidate.
    if (streaming_plugins_decoder_plan(session, index, both) != STREAMING_DECODE_SOFTWARE ||
        streaming_plugins_decoder_plan(session, index, STREAMING_DECODE_HARDWARE) != STREAMING_DECODE_HARDWARE ||
        streaming_plugins_decoder_plan(session, index, 0) != -1 ||
        streaming_plugins_decoder_plan(session, index, 4) != -1 ||
        streaming_plugins_decoder_plan(session, UINT32_MAX, both) != -1 ||
        streaming_plugins_disable(session, index) != 0 ||
        streaming_plugins_decoder_plan(session, index, both) != -1) goto done;
    puts("C plugin manager verified adaptive policy, invalid masks and disabled provider");
    status = 0;
done:
    streaming_plugins_close(session);
    return status;
}
