// Export a fresh linear DMA-BUF. No DRM master or primary-node access.
#include <gbm.h>
#include <stdint.h>
#include <string.h>

int streaming_desktop_export(int render, uint32_t width, uint32_t height,
                             const uint8_t *pixels, uint32_t *pitch) {
    struct gbm_device *device = gbm_create_device(render);
    if (!device) return -1;
    int fd = -1;
    struct gbm_bo *bo = gbm_bo_create(device, width, height, GBM_FORMAT_XRGB8888,
                                     GBM_BO_USE_LINEAR | GBM_BO_USE_RENDERING);
    if (bo) {
        uint32_t stride = 0;
        void *data = NULL;
        uint8_t *dest = gbm_bo_map(bo, 0, 0, width, height, GBM_BO_TRANSFER_WRITE, &stride, &data);
        if (dest) {
            if (stride >= 4 * width) {
                for (uint32_t i = 0; i < height; ++i)
                    memcpy(dest + (size_t)i * stride, pixels + (size_t)i * width * 4, width * 4);
            }
            gbm_bo_unmap(bo, data);
            if (stride >= 4 * width) {
                *pitch = gbm_bo_get_stride(bo);
                fd = gbm_bo_get_fd(bo);
            }
        }
        gbm_bo_destroy(bo);
    }
    gbm_device_destroy(device);
    return fd;
}
