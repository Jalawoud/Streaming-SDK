// Add the first source as an inset. The viewer converts uploaded source
// pixels into a Vulkan texture and lends this plugin its recording context.
#include <stdlib.h>
#include "draw_vulkan.h"

typedef struct {
    PFN_vkCmdBlitImage blit;
    uint64_t shown;
} Inset;

static void *start(const StreamingOpenV1 *info) {
    const StreamingDrawOpenV1 *draw = (const StreamingDrawOpenV1 *)info;
    if (info->size < sizeof(*draw) || draw->backend != STREAMING_DRAW_VULKAN) return NULL;
    const StreamingVulkanDeviceV1 *device = draw->device;
    if (!device || device->size < sizeof(*device)) return NULL;
    PFN_vkCmdBlitImage blit = (PFN_vkCmdBlitImage)device->get_proc(device->device, "vkCmdBlitImage");
    if (!blit) return NULL;
    Inset *inset = calloc(1, sizeof(*inset));
    if (inset) inset->blit = blit;
    return inset;
}

static int32_t layer(void *context, const StreamingDrawFrameV1 *frame, StreamingLayerV1 *out) {
    Inset *inset = context;
    const StreamingImageV1 *source = streaming_find_image(frame, STREAMING_IMAGE_SOURCE, NULL);
    if (!source) {
        out->area[2] = 0;
        return 0;
    }
    if (!frame->fresh && inset->shown == source->id) return 0;
    const StreamingVulkanFrameV1 *record = frame->context;
    const StreamingVulkanImageV1 *from = source->view, *to = frame->target;
    if (record->size < sizeof(*record) || from->size < sizeof(*from) ||
        to->size < sizeof(*to)) return -1;

    const uint32_t x = frame->width * 3 / 4, y = frame->height * 3 / 4;
    VkImageBlit area = {
        .srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
        .srcOffsets = {{0, 0, 0}, {(int32_t)source->width, (int32_t)source->height, 1}},
        .dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1},
        .dstOffsets = {{(int32_t)x, (int32_t)y, 0}, {(int32_t)frame->width, (int32_t)frame->height, 1}},
    };
    inset->blit(record->command, from->image, VK_IMAGE_LAYOUT_GENERAL,
                to->image, VK_IMAGE_LAYOUT_GENERAL, 1, &area, VK_FILTER_LINEAR);
    out->flags = STREAMING_LAYER_POINTER; // Allow the user to raise the inset.
    out->area[0] = (float)x / frame->width;
    out->area[1] = (float)y / frame->height;
    out->area[2] = 1 - out->area[0];
    out->area[3] = 1 - out->area[1];
    inset->shown = source->id;
    return 1;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingDrawMediaV1 table = {
        .base = {.version = STREAMING_MEDIA_ABI, .size = sizeof(table), .id = "core.video-draw.inset",
                 .contract = "video-draw/1", .open = start, .close = free},
        .layer = layer,
    };
    return &table.base;
}
