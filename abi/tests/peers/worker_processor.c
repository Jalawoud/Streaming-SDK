// Only the supplied disposable surfaces are mapped. No capture or display APIs.
#include <stdint.h>
#include <string.h>
#include <sys/mman.h>
#include "fixture/buffer_access.h"

enum { SIZE = 64 * 64 * 4 };

static int transfer(int fd, int write, uint8_t *data) {
    void *buffer = mmap(NULL, SIZE, write ? PROT_WRITE : PROT_READ, MAP_SHARED, fd, 0);
    if (buffer == MAP_FAILED) return -1;
    int result = sync_access(fd, write, 0);
    if (!result) {
        if (write) memcpy(buffer, data, SIZE);
        else memcpy(data, buffer, SIZE);
        result = sync_access(fd, write, 1);
    }
    if (munmap(buffer, SIZE)) return -1;
    return result;
}

int process_test_frame(int input, int output) {
    uint8_t data[SIZE];
    if (transfer(input, 0, data)) return -1;
    for (unsigned i = 0; i < SIZE; ++i) data[i] ^= 255;
    if (transfer(output, 1, data)) return -1;
    return export_fence(output);
}
