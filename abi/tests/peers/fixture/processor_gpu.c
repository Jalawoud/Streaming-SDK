// Synthetic, disposable i915 objects only. Never import an existing surface.
#define _POSIX_C_SOURCE 200809L
#include <fcntl.h>
#include <stdint.h>
#include <string.h>
#include <unistd.h>
#include "buffer_access.h"
#include <i915_drm.h>
#include <xf86drm.h>

int allocate_linear(int fd, uint64_t length) {
    if (drmGetNodeTypeFromFd(fd) != DRM_NODE_RENDER) {
        errno = ENODEV;
        return -1;
    }
    drmVersionPtr version = drmGetVersion(fd);
    if (!version) return -1;
    int supported = version->name && strcmp(version->name, "i915") == 0;
    drmFreeVersion(version);
    if (!supported) {
        errno = ENODEV;
        return -1;
    }
    struct drm_i915_gem_create create = {.size = length};
    if (drmIoctl(fd, DRM_IOCTL_I915_GEM_CREATE, &create)) return -1;
    int buffer = -1;
    int result = drmPrimeHandleToFD(fd, create.handle, DRM_CLOEXEC | DRM_RDWR, &buffer);
    int saved = errno;
    drmCloseBufferHandle(fd, create.handle);
    if (result) {
        errno = saved;
        return -1;
    }
    return buffer;
}
