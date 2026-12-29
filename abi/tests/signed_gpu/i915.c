// Test-only i915 hardware control. Use a fresh private GEM object, never a
// display surface or a buffer from a running application.
#define _GNU_SOURCE
#include <drm.h>
#include <i915_drm.h>
#include <fcntl.h>
#include <stdint.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <sys/sysmacros.h>
#include <unistd.h>

int round_trip_i915(const char *path, uint32_t seed, uint32_t out[4]) {
    int fd = open(path, O_CLOEXEC | O_NOFOLLOW | O_RDWR);
    if (fd < 0)
        return 1;
    struct stat st;
    char name[32] = {0};
    struct drm_version version = {.name_len = sizeof(name) - 1, .name = name};
    int device = 0;
    struct drm_i915_getparam id = {.param = I915_PARAM_CHIPSET_ID, .value = &device};
    struct drm_i915_gem_create object = {.size = 4096};
    int status = 2;
    if (fstat(fd, &st) || !S_ISCHR(st.st_mode) || major(st.st_rdev) != 226
        || minor(st.st_rdev) < 128 || ioctl(fd, DRM_IOCTL_VERSION, &version)
        || strcmp(name, "i915") || ioctl(fd, DRM_IOCTL_I915_GETPARAM, &id)
        || device <= 0 || ioctl(fd, DRM_IOCTL_I915_GEM_CREATE, &object))
        goto done;
    uint32_t pattern[1024], actual[1024];
    for (uint32_t i = 0; i < 1024; ++i)
        pattern[i] = seed ^ (i * UINT32_C(2654435761));
    struct drm_i915_gem_mmap_offset map = {
        .handle = object.handle, .flags = I915_MMAP_OFFSET_WB
    };
    struct drm_gem_close release = {.handle = object.handle};
    status = 3;
    if (ioctl(fd, DRM_IOCTL_I915_GEM_MMAP_OFFSET, &map)) {
        // Devices with local memory choose their own caching mode.
        map.flags = I915_MMAP_OFFSET_FIXED;
        if (ioctl(fd, DRM_IOCTL_I915_GEM_MMAP_OFFSET, &map))
            goto free_object;
    }
    status = 4;
    void *view = mmap(NULL, sizeof(pattern), PROT_READ | PROT_WRITE, MAP_SHARED, fd, map.offset);
    if (view == MAP_FAILED)
        goto free_object;
    memcpy(view, pattern, sizeof(pattern));
    if (munmap(view, sizeof(pattern)))
        goto free_object;
    status = 5;
    view = mmap(NULL, sizeof(actual), PROT_READ, MAP_SHARED, fd, map.offset);
    if (view == MAP_FAILED)
        goto free_object;
    memcpy(actual, view, sizeof(actual));
    if (munmap(view, sizeof(actual)))
        goto free_object;
    status = 6;
    if (memcmp(pattern, actual, sizeof(pattern)) == 0) {
        out[0] = minor(st.st_rdev);
        out[1] = device;
        out[2] = sizeof(actual);
        out[3] = actual[1023];
        status = 0;
    }
free_object:
    if (ioctl(fd, DRM_IOCTL_GEM_CLOSE, &release))
        status = 7;
done:
    close(fd);
    return status;
}
