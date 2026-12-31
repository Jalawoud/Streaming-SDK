// Independent executable for the five-frame local filter integration test.
// Only the fixed fixture schema is accepted. Production filters should parse
// the length-delimited JSON object and validate their full supported formats.
#include "frame_timing.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif

#define CHECK(expr) do { if (!(expr)) return 1; } while (0)
enum { SIDE = 256, PIXELS = SIDE * SIDE, FRAME = PIXELS * 3 / 2 };
static uint8_t plane[FRAME];

int main(int argc, char **argv) {
    _Static_assert(sizeof(StreamingFrameMeta) == 56, "unexpected frame ABI");
#ifdef _WIN32
    CHECK(_setmode(_fileno(stdin), _O_BINARY) >= 0);
    CHECK(_setmode(_fileno(stdout), _O_BINARY) >= 0);
#endif
    if (argc == 1) {
        const char *grants = getenv("STREAMING_EFFECTIVE_GRANTS");
        CHECK(grants && strstr(grants, "\"level\":\"user\"") && strstr(grants, "\"operations\":[]"));
        CHECK(!getenv("STREAMING_LOCAL_FIXTURE_PRIVATE") && !getenv("STREAMING_PLUGIN_GPU"));
    } else {
        CHECK(argc == 2 && !strcmp(argv[1], "--fixture-reference"));
    }

    uint32_t size;
    char config[4096] = {0};
    CHECK(fread(&size, 4, 1, stdin) && size && size < sizeof(config));
    CHECK(fread(config, size, 1, stdin));
    CHECK(strstr(config, "\"contract\":\"video-filter-worker/1\""));
    CHECK(strstr(config, "\"id\":\"local.video-filter.highlight\""));
    CHECK(strstr(config, "\"bytes\":98304") && strstr(config, "\"width\":256") &&
          strstr(config, "\"height\":256") && strstr(config, "\"fps\":60"));
    CHECK(strstr(config, "\"hdr\":false") && strstr(config, "\"format\":1"));
    const int active = !!strstr(config, "\"highlight\":true");
    CHECK(active || strstr(config, "\"highlight\":false"));
    const int short_reply = !!strstr(config, "\"truncate\":true");
    CHECK(fwrite("STFILT01", 8, 1, stdout) && !fflush(stdout));

    StreamingFrameMeta meta;
    unsigned index = 0;
    while (fread(&meta, sizeof(meta), 1, stdin)) {
        CHECK(meta.tags[0] == index && !meta.tags[3] && meta.decode_submit_us);
        CHECK(fread(plane, FRAME, 1, stdin));
#ifdef STREAMING_FIXTURE_LUMA
        static const uint8_t luma[] = {STREAMING_FIXTURE_LUMA};
        CHECK(index < sizeof(luma) && plane[0] == luma[index] && plane[FRAME - 1] == 128);
#else
        CHECK(plane[0] == 16 + index && plane[FRAME - 1] == 128);
#endif
        if (active) {
            for (unsigned i = index; i < PIXELS; i += SIDE) plane[i] ^= 127;
        }
        if (short_reply) {
            CHECK(fwrite(plane, FRAME - 1, 1, stdout) && !fflush(stdout));
            return 0;
        }
        CHECK(fwrite(plane, FRAME, 1, stdout) && !fflush(stdout));
        index++;
    }
    return index == 5 ? 0 : 1;
}
