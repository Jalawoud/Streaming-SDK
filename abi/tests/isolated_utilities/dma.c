// Test fixture only. Read one fresh 64x64 DRM object after its sync_file.
#include <poll.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/mman.h>
#include "../peers/fixture/buffer_access.h"

enum { SIZE = 64 * 64 * 4 };

int inspect_pattern(int fd, int fence) {
    struct pollfd wait = {.fd = fence, .events = POLLIN};
    if (poll(&wait, 1, 1000) != 1 || wait.revents != POLLIN) return -1;
    const uint8_t *src = mmap(NULL, SIZE, PROT_READ, MAP_SHARED, fd, 0);
    if (src == MAP_FAILED) return -1;
    int result = sync_access(fd, 0, 0);
    if (!result) {
        result = src[0];
        for (unsigned i = 0; i < SIZE; ++i) {
            if (src[i] != (uint8_t)(i * 31 + src[0])) {
                result = -1;
                break;
            }
        }
        if (sync_access(fd, 0, 1)) result = -1;
    }
    if (munmap((void *)src, SIZE)) return -1;
    return result;
}
