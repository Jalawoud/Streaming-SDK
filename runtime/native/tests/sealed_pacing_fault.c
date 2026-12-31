// A valid Hello first, then one deliberately unusable response.
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
int main(void) {
    for (unsigned i = 0; i < 2; ++i) {
        unsigned char data[36];
        uint32_t n;
        if (fread(&n, 4, 1, stdin) != 1 || n != sizeof(data) ||
            fread(data, n, 1, stdin) != 1) return 1;
        if (i) {
#ifdef STALE
            data[0] = 1;
#elif defined(OVERSIZE)
            n = UINT32_MAX;
#elif defined(TRUNCATE)
            if (fwrite(&n, 4, 1, stdout) != 1) return 1;
            return fwrite(data, 8, 1, stdout) == 1 ? 0 : 1;
#elif defined(TIMEOUT)
            sleep(5);
#elif defined(WRONG_OP)
            data[12] ^= 1;
#else
#error "Choose a response fault"
#endif
        }
        if (fwrite(&n, 4, 1, stdout) != 1 ||
            fwrite(data, sizeof(data), 1, stdout) != 1 || fflush(stdout)) return 1;
    }
    // A complete but invalid reply must be rejected even while we are alive.
    return fgetc(stdin) == EOF ? 0 : 1;
}
