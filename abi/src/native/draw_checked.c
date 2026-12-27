#include "plugin_draw.h"

#ifdef _WIN32
int streaming_draw_d3d11(M7PluginDraw *draw, void *back, const void *storage, size_t len) {
#ifdef _MSC_VER
    if ((uintptr_t)storage % __alignof(M7DrawFrameV1)) return -1;
#else
    if ((uintptr_t)storage % _Alignof(M7DrawFrameV1)) return -1;
#endif
    const M7DrawFrameV1 *frame = storage;
    if (!frame || len < sizeof(*frame) || frame->size > len) return -1;
    return m7_draw_d3d11(draw, back, frame);
}
#endif
