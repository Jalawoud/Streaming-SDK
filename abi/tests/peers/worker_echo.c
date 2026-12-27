/* Isolated fixture for tests/peers. The ordinary and scoped protocols both
 * wait for EOF so that a clean retirement is observable by the test. */
#include <arpa/inet.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static int send_frame(const char *json) {
    size_t size = strlen(json);
    uint32_t header = htonl((uint32_t)size);
    return fwrite(&header, sizeof header, 1, stdout) == 1 &&
           fwrite(json, 1, size, stdout) == size && fflush(stdout) == 0;
}

static int scoped(void) {
    if (!send_frame("{\"protocol\":\"vibeshine.interfaces.v4\",\"descriptor\":{"
                    "\"id\":\"example.echo\",\"major\":1,\"minor\":0,\"operations\":[\"echo\"]}}"))
        return 1;

    unsigned char previous[16], id[16];
    for (unsigned exchange = 0; exchange < 2; ++exchange) {
        uint32_t header;
        if (fread(&header, sizeof header, 1, stdin) != 1) return 2;
        char request[1024], reply[1200];
        size_t size = ntohl(header);
        if (size < 3 || size >= sizeof request || fread(request, 1, size, stdin) != size) return 2;
        request[size] = '\0';

        /* The fixture expects the SDK's compact scoped envelope and copies
         * the escaped JSON string intact. No host callbacks are requested. */
        const char prefix[] = "{\"id\":[";
        const char invocation[] = "],\"request\":{\"caller\":\"example.caller\","
                                  "\"operation\":\"echo\",\"payload\":";
        if (strncmp(request, prefix, sizeof prefix - 1)) return 3;
        const char *part = request + sizeof prefix - 1;
        for (int i = 0; i < 16; ++i) {
            char *end;
            unsigned long byte = strtoul(part, &end, 10);
            if (end == part || byte > 255 || (i != 15 && *end != ',')) return 4;
            id[i] = (unsigned char)byte;
            part = i == 15 ? end : end + 1;
        }
        if (exchange && !memcmp(previous, id, sizeof id)) return 4;
        memcpy(previous, id, sizeof id);
        if (strncmp(part, invocation, sizeof invocation - 1)) return 5;
        const char *payload = part + sizeof invocation - 1;
        if (*payload != '"' || strcmp(request + size - 3, "\"}}")) return 6;
        request[size - 2] = '\0';
        int n = snprintf(reply, sizeof reply, "{\"decision\":{\"disposition\":\"Fulfilled\"},"
                         "\"result\":{\"Ok\":%s}}", payload);
        if (n < 0 || (size_t)n >= sizeof reply || !send_frame(reply)) return 7;
    }
    return getchar() != EOF || ferror(stdin);
}

static int direct(void) {
    if (getchar() != 255 || putchar(255) == EOF || fflush(stdout)) return 1;
    const unsigned char expected[] = {0, 1, 255, 'x', '\n', 0};
    unsigned char payload[sizeof expected];
    if (fread(payload, 1, sizeof payload, stdin) != sizeof payload ||
        memcmp(payload, expected, sizeof payload)) return 2;
    if (putchar(0) == EOF || fflush(stdout)) return 3;
    return getchar() != EOF || ferror(stdin);
}

int main(void) {
    return getenv("VIBESHINE_SCOPED_CALLS") ? scoped() : direct();
}
