/* CPU-only fixture for the SDK's dynamically loaded NvCVImage and VFX ABI.
 * The test process redirects every runtime dependency including libcuda here. */
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
    uint32_t width, height;
    int pitch, format, type;
    uint8_t pixel_bytes, component_bytes, components, planar, gpu_mem, color, reserved[2];
    void *pixels, *delete_ptr, *delete_proc;
    uint64_t bytes;
} Image;

typedef struct { int failures; } Stream;
typedef struct { Stream *stream; Image *src, *dst; } Effect;

int cuCtxSynchronize(void) { return -1; }
int cuStreamSynchronize(void *handle) {
    Stream *stream = handle;
    if (stream->failures <= 0) return 0;
    --stream->failures;
    return -1;
}

int NvVFX_CudaStreamCreate(void **out) { return !(*out = calloc(1, sizeof(Stream))); }
int NvVFX_CudaStreamDestroy(void *stream) { free(stream); return 0; }
int NvVFX_CreateEffect(const char *name, void **out) {
    return strcmp(name, "TrueHDR") || !(*out = calloc(1, sizeof(Effect)));
}
void NvVFX_DestroyEffect(void *handle) { free(handle); }
int NvVFX_SetCudaStream(void *handle, const char *key, void *stream) {
    ((Effect *)handle)->stream = stream;
    return strcmp(key, "CudaStream");
}
int NvVFX_SetU32(void *handle, const char *name, uint32_t value) {
    return !handle || !name || value > 1000;
}
int NvVFX_SetImage(void *handle, const char *key, Image *image) {
    Effect *fx = handle;
    if (!strcmp(key, "SrcImage0")) fx->src = image;
    else if (!strcmp(key, "DstImage0")) fx->dst = image;
    else return -1;
    return 0;
}
int NvVFX_Load(void *handle) {
    Effect *fx = handle;
    if (fx->src->width == 24) {
        fx->stream->failures = 1;
        return -1; /* unconfirmed startup retirement */
    }
    return fx->src->width == 28; /* normal startup failure */
}
int NvVFX_Run(void *handle, int count) {
    Effect *fx = handle;
    uint8_t pixel = *(uint8_t *)fx->src->pixels;
    if (pixel == 127) fx->stream->failures = 2;
    *(uint8_t *)fx->dst->pixels = pixel ^ 0xff;
    return count != 1;
}

static int describe(Image *image, uint32_t w, uint32_t h, int pitch, void *pixels,
                    uint32_t format, uint32_t type, uint32_t planar, uint32_t gpu) {
    *image = (Image){.width=w, .height=h, .pitch=pitch, .pixels=pixels, .format=format,
                     .type=type, .pixel_bytes=4, .planar=planar, .gpu_mem=gpu};
    return !pixels;
}
int NvCVImage_Init(Image *image, uint32_t w, uint32_t h, int pitch, void *pixels,
                   uint32_t format, uint32_t type, uint32_t planar, uint32_t gpu) {
    if (w == 20) return -1; /* force fallback to private images */
    return describe(image,w,h,pitch,pixels,format,type,planar,gpu);
}
int NvCVImage_Alloc(Image *image, uint32_t w, uint32_t h, uint32_t format,
                    uint32_t type, uint32_t planar, uint32_t gpu, uint32_t align) {
    int pitch = (int)(4 * w + 8);
    return !align || describe(image,w,h,pitch,calloc(h,pitch),format,type,planar,gpu);
}
void NvCVImage_Dealloc(Image *image) { free(image->pixels); }
