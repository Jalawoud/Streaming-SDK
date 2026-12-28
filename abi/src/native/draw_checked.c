#include "plugin_draw.h"

#ifdef _WIN32
int streaming_bridge_draw_d3d11(StreamingPluginDraw *draw, void *back, const void *storage, size_t len) {
#ifdef _MSC_VER
    if ((uintptr_t)storage % __alignof(StreamingDrawFrameV1)) return -1;
#else
    if ((uintptr_t)storage % _Alignof(StreamingDrawFrameV1)) return -1;
#endif
    const StreamingDrawFrameV1 *frame = storage;
    if (!frame || len < sizeof(*frame) || frame->size > len) return -1;
    return streaming_draw_d3d11(draw, back, frame);
}
#endif
