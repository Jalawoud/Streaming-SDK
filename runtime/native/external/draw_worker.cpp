// Executes inside the library's isolated worker. The private device is never
// the presenter's. Draw and filter callbacks in one library share one process.
#include "draw_wire.h"
#include <memory>
#ifdef _WIN32
#include "draw_d3d_worker.h"
#else
#include "draw_gl_worker.h"
#endif

namespace external {
namespace {
using namespace drawing;

bool render(Worker &w, Canvas &canvas, const StreamingDrawMediaV1 &api, bool layer, Reader &in, Bytes &out) {
  Frame req;
  StreamingLayerV1 state{};
  if (!in.read(req) || req.count > MaxImages || req.colour > STREAMING_COLOUR_PQ_BT2020 ||
      (layer && (!api.layer || !in.read(state))) || (!layer && !api.effect)) return false;
  const size_t bytes = pixels(req.width, req.height);
  if (!bytes) return false;
  Image images[MaxImages];
  StreamingImageV1 views[MaxImages]{};
  for (uint32_t i = 0; i < req.count; ++i) {
    auto &image = images[i];
    if (!in.read(image) || image.kind > STREAMING_IMAGE_SOURCE || image.colour > STREAMING_COLOUR_PQ_BT2020 ||
        image.name[64]) return false;
    const size_t size = pixels(image.width, image.height);
    if (!size || size > in.left()) return false;
    auto &view = views[i];
    view.kind = image.kind;
    view.width = image.width;
    view.height = image.height;
    view.colour = image.colour;
    view.name = image.name[0] ? image.name : nullptr;
    view.id = image.id;
    memcpy(view.content, image.content, sizeof(view.content));
    if (!canvas.image(i, view, in.take(size), size, image.format)) return false;
  }
  if (in.left()) return false;
  StreamingDrawFrameV1 f{};
  f.size = sizeof(f);
  f.epoch = req.epoch;
  f.id = req.id;
  f.frame = &req.meta;
  f.target_us = req.target_us;
  f.now_us = req.now_us;
  f.width = req.width;
  f.height = req.height;
  f.colour = req.colour;
  f.fresh = req.fresh;
  f.picture = req.picture;
  f.images = views;
  f.image_count = req.count;
  f.image_size = sizeof(*views);
  if (!canvas.begin(f, layer, req.format)) return false;
  const int32_t changed = layer ? api.layer(w.context, &f, &state) : api.effect(w.context, &f);
  append(out, changed);
  if (layer) append(out, state);
  if (changed != 1) return true;
  const size_t offset = out.size();
  out.resize(offset + bytes);
  return canvas.read(f, layer, out.data() + offset, bytes);
}
} // namespace

uint64_t draw_callbacks(const StreamingMediaV1 *api) {
  using namespace drawing;
  if (api->size < sizeof(StreamingDrawMediaV1)) return 0;
  const auto &draw = *reinterpret_cast<const StreamingDrawMediaV1 *>(api);
  return uint64_t(!!draw.layer) * Layer | uint64_t(!!draw.effect) * Effect |
         uint64_t(!!draw.viewport) * Viewport | uint64_t(!!draw.redraw) * Redraw;
}

bool draw_open(Worker &w, StreamingDrawOpenV1 &info) {
  auto canvas = std::make_unique<drawing::Canvas>();
  const auto &api = *reinterpret_cast<const StreamingDrawMediaV1 *>(w.api);
  if (!canvas->open(info, api.effect != nullptr)) return false;
  w.context = w.api->open(&info.base);
  if (!w.context) return false;
  w.extra = canvas.release();
  return true;
}

void draw_close(Worker &w) {
  std::unique_ptr<drawing::Canvas> canvas(static_cast<drawing::Canvas *>(w.extra));
  if (canvas && canvas->current() && w.context) w.api->close(w.context);
  w.extra = w.context = nullptr;
}

bool draw_reset(Worker &w) {
  if (!static_cast<drawing::Canvas *>(w.extra)->current()) return false;
  if (w.api->reset) w.api->reset(w.context);
  return true;
}

bool draw_call(Worker &w, uint32_t op, Reader &in, Bytes &out) {
  using namespace drawing;
  auto &canvas = *static_cast<Canvas *>(w.extra);
  if (!canvas.current()) return false;
  const auto &api = *reinterpret_cast<const StreamingDrawMediaV1 *>(w.api);
  switch (op) {
    case GetRedraw: {
      uint64_t now;
      if (!api.redraw || !in.read(now) || in.left()) return false;
      append(out, api.redraw(w.context, now));
      return true;
    }
    case GetViewport: {
      StreamingViewportV1 area;
      if (!api.viewport || !in.read(area) || in.left()) return false;
      api.viewport(w.context, &area);
      append(out, area);
      return true;
    }
    case PaintLayer:
    case PaintEffect:
      return render(w, canvas, api, op == PaintLayer, in, out);
    default:
      return false;
  }
}

} // namespace external
