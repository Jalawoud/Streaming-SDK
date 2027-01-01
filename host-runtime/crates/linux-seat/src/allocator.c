#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <gbm.h>
#include <stdlib.h>
#include <sys/stat.h>
#include <unistd.h>

static int render_fd = -1;
static dev_t seat_device;

__attribute__((constructor)) static void initialize(void) {
    unsetenv("LD_PRELOAD");
    const char *card = getenv("SEAT_CARD");
    const char *render = getenv("SEAT_RENDER_NODE");
    struct stat st;
    if (!card || !render || stat(card, &st) || !S_ISCHR(st.st_mode)) return;
    seat_device = st.st_rdev;
    // GBM borrows the descriptor. Keep one render fd for KWin's lifetime.
    render_fd = open(render, O_RDWR | O_CLOEXEC);
}

struct gbm_device *gbm_create_device(int fd) {
    struct gbm_device *(*create)(int) = dlsym(RTLD_NEXT, "gbm_create_device");
    if (!create) return NULL;
    struct stat st;
    if (render_fd >= 0 && !fstat(fd, &st) && S_ISCHR(st.st_mode) && st.st_rdev == seat_device)
        return create(render_fd);
    return create(fd);
}

// Xwayland receives the scanout device as Wayland's main DMA-BUF device.
// A virtual KMS card has no render node. Resolve that one device to the
// same GPU that backs the compositor's GBM allocations.
#include <stdint.h>
typedef struct _drmDevice *drmDevicePtr;
int drmGetDeviceFromDevId(dev_t dev, uint32_t flags, drmDevicePtr *out) {
    int (*lookup)(dev_t, uint32_t, drmDevicePtr *) = dlsym(RTLD_NEXT, "drmGetDeviceFromDevId");
    if (!lookup) return -1;
    struct stat st;
    if (getenv("SEAT_XWAYLAND") && dev == seat_device && render_fd >= 0 && !fstat(render_fd, &st))
        dev = st.st_rdev;
    return lookup(dev, flags, out);
}
