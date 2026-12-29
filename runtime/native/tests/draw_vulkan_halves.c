// An independent callback using the public device contract in trusted mode
// and the private worker GL context in SDK User mode. Swap the two halves of
// one packed RGB10 picture, without any sampler, shader, queue or CPU mapping.
#define GL_GLEXT_PROTOTYPES
#include <GL/gl.h>
#include "draw_vulkan.h"
#include <stdlib.h>

typedef struct {
    PFN_vkCmdCopyImage copy;
    void *gl;
} State;

static void *start(const StreamingOpenV1 *info) {
    const StreamingDrawOpenV1 *open = (const StreamingDrawOpenV1 *)info;
    if (!info || info->window || info->size < sizeof(*open) || !open->device) return NULL;
    State *s = calloc(1, sizeof(*s));
    if (!s) return NULL;
    if (open->backend == STREAMING_DRAW_VULKAN) {
        const StreamingVulkanDeviceV1 *vk = open->device;
        if (vk->size >= sizeof(*vk) && vk->device && vk->instance && vk->physical && vk->get_proc)
            s->copy = (PFN_vkCmdCopyImage)vk->get_proc(vk->device, "vkCmdCopyImage");
        if (s->copy) return s;
    } else if (open->backend == STREAMING_DRAW_OPENGL) {
        s->gl = open->device;
        return s;
    }
    free(s);
    return NULL;
}

static int32_t swap(void *p, const StreamingDrawFrameV1 *frame) {
    const State *s = p;
    const StreamingImageV1 *picture = streaming_find_image(frame, STREAMING_IMAGE_PICTURE, NULL);
    if (!frame->target || !frame->context || !picture || !picture->view ||
        picture->view != picture->texture || picture->width != 256 || picture->height != 256 ||
        frame->width != 256 || frame->height != 256 || frame->colour != STREAMING_COLOUR_PQ_BT2020 ||
        picture->colour != frame->colour || picture->id != frame->id) return -1;

    if (s->copy) {
        const StreamingVulkanFrameV1 *vk = frame->context;
        const StreamingVulkanImageV1 *input = picture->view, *output = frame->target;
        if (vk->size < sizeof(*vk) || !vk->command || vk->slot >= STREAMING_VULKAN_DRAW_SLOTS ||
            input->size < sizeof(*input) || output->size < sizeof(*output) ||
            !input->image || !output->image || !input->view || !output->view ||
            input->image == output->image || input->format != output->format ||
            (input->format != VK_FORMAT_A2B10G10R10_UNORM_PACK32 &&
             input->format != VK_FORMAT_A2R10G10B10_UNORM_PACK32)) return -1;
        const VkImageSubresourceLayers colour = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        const VkImageCopy regions[] = {
            {colour, {0,   0, 0}, colour, {128, 0, 0}, {128, 256, 1}},
            {colour, {128, 0, 0}, colour, {0,   0, 0}, {128, 256, 1}},
        };
        s->copy(vk->command, input->image, VK_IMAGE_LAYOUT_GENERAL, output->image,
                VK_IMAGE_LAYOUT_GENERAL, 2, regions);
        return 1;
    }
    if (s->gl != frame->context) return -1;
    GLuint src;
    GLint saved;
    glGetIntegerv(GL_READ_FRAMEBUFFER_BINDING, &saved);
    glGenFramebuffers(1, &src);
    glBindFramebuffer(GL_READ_FRAMEBUFFER, src);
    glFramebufferTexture2D(GL_READ_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D,
                           (GLuint)(uintptr_t)picture->view, 0);
    glBlitFramebuffer(0, 0, 128, 256, 128, 0, 256, 256, GL_COLOR_BUFFER_BIT, GL_NEAREST);
    glBlitFramebuffer(128, 0, 256, 256, 0, 0, 128, 256, GL_COLOR_BUFFER_BIT, GL_NEAREST);
    glBindFramebuffer(GL_READ_FRAMEBUFFER, (GLuint)saved);
    glDeleteFramebuffers(1, &src);
    return glGetError() == GL_NO_ERROR ? 1 : -1;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDrawMediaV1 api = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(api),
            .id = "core.video-draw.halves", .contract = "video-draw/1", .open = start, .close = free},
        .effect = swap,
    };
    return &api.base;
}
