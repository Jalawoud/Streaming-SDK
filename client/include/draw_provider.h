#pragma once
#include "provider_extensions.h"
#include "support_provider.h"

// Ordinary video-draw/1 callbacks add to the finished picture after scaling,
// colour and FSR, before the host's HUD and its only Present. A plan-only
// binding instead configures the presenter's original scaling pass.
//
//   picture -> effect -> view and place -> layers -> HUD -> Present
//
// A layer is an overlay on a surface of its own. The host puts them together
// like windows on a desktop. Layers never clash, so they claim nothing.
//
// The picture itself exists once. A binding claims the part it wants to control:
//   "picture.effect"  changes the whole picture. Calls effect or negotiates a plan.
//   "picture.view"    chooses the part that shows, for a zoom. Calls viewport.
//   "picture.place"   chooses where it goes, for a split screen. Calls viewport.
// To combine providers all must mark the same operation "stackable".
// Effect plans can only stack with other plans. See support_provider.h
// for legacy effect callbacks.
//
// video-source/1 supplies one more image. A camera, a second computer and a
// test pattern are all the same thing to a draw plugin.
//
// The presenter dispatches ordinary draw operations. A worker may also
// receive plan changes on a control thread between calls. Every pointer is
// borrowed for one call, except the device, which outlives close. Do not
// retain a texture, view or target, wait for the GPU, or call Present.
// Time spent drawing, on the CPU or the GPU, delays the picture.

// Graphics API of every object in this header. A plugin that does not know the
// value must return NULL from open. Check before using ANY graphics handle.
enum {
  STREAMING_DRAW_D3D11 = 1,
  STREAMING_DRAW_OPENGL = 2, // desktop OpenGL 3.3+
  STREAMING_DRAW_VULKAN = 3,
  STREAMING_DRAW_GLES = 4,   // OpenGL ES 3.0+
  STREAMING_DRAW_GL21 = 5,   // desktop OpenGL 2.1 with EXT_framebuffer_object
  STREAMING_DRAW_PLANNING = 6, // open for a plan only. device is always NULL.
  STREAMING_DRAW_PIXELS = 7, // video-source/1 only. Return RGBA8/BGRA8, no device or context.
};

// In GL backends the current context belongs to this callback. A native
// presenter can use SDL_GLContext, and an isolated worker uses private EGL.
// Check the backend for the expected shader version and vertex API.
// The target framebuffer is already bound. target is its GLuint name encoded
// as (void *)(uintptr_t)name. texture, view and source view encode a GLuint
// GL_TEXTURE_2D the same way. The bottom row is at v=0, including uploaded
// sources. Areas and viewports still use the top left as their origin.
// Draw on this context only. Keep open, close, viewport and redraw free of
// state changes. During draw, use private GL objects, texture units 0..2,
// a program and VAO. Restore other state if changed. Do not switch contexts.
// For Vulkan handles and synchronization see draw_vulkan.h.

// Capabilities in the provider table. The image requests cost a copy per picture.
enum {
  STREAMING_DRAW_PICTURE = 2048,  // lend layers the picture below them. Legacy effect callbacks always get it
  STREAMING_DRAW_PREVIOUS = 4096, // also lend the effect the previous stream picture
  STREAMING_DRAW_PLAN = 8192, // exclusively a StreamingDrawPlanV1, no borrowed images
};

// Additional base.flags bit for isolated video-draw/1 opens. The SDK has
// created a hardware GL context on the user-selected render node. A zero
// bit is also possible with older viewers and trusted native contexts.
enum { STREAMING_DRAW_ACCELERATED = 1u << 20 };

typedef struct {
  StreamingOpenV1 base; // check base.size before reading past it
  void *device;  // D3D11: ID3D11Device. For other APIs see backend notes above.
  uint32_t backend;
} StreamingDrawOpenV1;

enum { STREAMING_COLOUR_SRGB, STREAMING_COLOUR_PQ_BT2020 }; // R'G'B' as sent to the display
enum { STREAMING_IMAGE_PICTURE, STREAMING_IMAGE_PREVIOUS, STREAMING_IMAGE_SOURCE };

typedef struct {
  uint32_t kind, width, height, colour;
  const char *name;  // provider ID of a source, otherwise NULL
  uint64_t id;       // changes whenever the pixels do
  float content[4];  // normalized x, y, width, height without black bars
  void *texture, *view; // D3D11: ID3D11Texture2D and ID3D11ShaderResourceView
} StreamingImageV1;

typedef struct {
  uint32_t size, epoch;     // epoch changes when timing or the window size resets
  uint64_t id;
  const StreamingFrameMeta *frame; // streaming_generated() is true for a host-made picture
  uint64_t target_us, now_us; // planned display time or 0, and the current time
  uint32_t width, height;   // of the target and the window
  uint32_t colour;          // of the target. Always STREAMING_COLOUR_SRGB for a layer
  uint32_t fresh;           // a layer's surface is empty, whatever it held before
  StreamingViewportV1 picture;     // the part of the stream that shows, and where
  // D3D11 and OpenGL start with this target and a full-size viewport.
  // Vulkan supplies a command buffer with no active render pass.
  void *context, *target;   // D3D11: ID3D11DeviceContext and ID3D11RenderTargetView
  const void *images;       // use streaming_image(), a later StreamingImageV1 may be longer
  uint32_t image_count, image_size;
} StreamingDrawFrameV1;

static inline const StreamingImageV1 *streaming_image(const StreamingDrawFrameV1 *f, uint32_t i) {
  return i < f->image_count ? (const StreamingImageV1 *)((const char *)f->images + (size_t)i * f->image_size) : NULL;
}
// The first image of a kind, or the source with this provider ID.
static inline const StreamingImageV1 *streaming_find_image(const StreamingDrawFrameV1 *f, uint32_t kind, const char *name) {
  for (uint32_t i = 0; i < f->image_count; ++i) {
    const StreamingImageV1 *image = streaming_image(f, i);
    if (image->kind == kind && (!name || (image->name && !strcmp(image->name, name)))) return image;
  }
  return NULL;
}

// The host keeps the area and flags between calls. Input reaches the plugin's
// desktop-input/1 half, which shares the end of the ID: core.video-draw.menu
// and core.desktop-input.menu. From the bottom up: more picture, layers that
// take no input, layers that do, and a mouse pointer. Within a level the one
// opened or clicked last is on top.
enum {
  STREAMING_LAYER_POINTER = 1, // takes clicks and touches inside its area
  STREAMING_LAYER_FOCUS = 2,   // takes keys, and the mouse while it has no position
  STREAMING_LAYER_CURSOR = 4,  // is a mouse pointer
  STREAMING_LAYER_BACK = 8,    // is more picture, such as the other half of a split screen
};
typedef struct {
  uint32_t size, flags;
  float area[4]; // the part of the window it covers. No width or height hides it
} StreamingLayerV1;

// Draw premultiplied sRGB on a surface that nobody else can see or touch. The
// host converts it for an HDR display. The surface keeps what you drew, so
// clear it before drawing something else, and return 0 while nothing changes.
// Return 1 after drawing, negative on error.
typedef int32_t (*StreamingLayerFn)(void *, const StreamingDrawFrameV1 *, StreamingLayerV1 *);

// Read STREAMING_IMAGE_PICTURE, write the whole target. Return 1 after drawing, 0 to
// leave the picture alone, negative on error. To run a supported effect, call
// its function with a changed copy of the frame: give it your own target, or
// your own image as the picture. Clear the context's state after it.
typedef int32_t (*StreamingEffectFn)(void *, const StreamingDrawFrameV1 *);

// An error turns this plugin off for the session and the next in the stack takes
// over. The others never notice. Leave out what you do not use.
typedef struct {
  StreamingMediaV1 base;
  StreamingLayerFn layer;
  StreamingEffectFn effect;
  // Asked before every picture, ahead of effect and layer. Fill in the half you
  // claimed: source is part of the stream picture, destination of the window. The host draws the
  // picture there in its own shape and maps the pointer to match.
  void (*viewport)(void *, StreamingViewportV1 *);
  // Return 1 to ask for another pass over the last picture when no new one is
  // due. The host decides if and when, at most once per 16 ms. It asks every
  // plugin, supported ones too.
  int32_t (*redraw)(void *, uint64_t now_us);
} StreamingDrawMediaV1;

// The trusted presenter can sample the original video planes directly when
// scaling, before drawing overlays. No frame, source, device handle, shader or
// API pointer crosses the worker boundary. Available on SDL GL 3.3, GL 2.1,
// ES 3.0, Linux Vulkan and Windows D3D11. The presenter chooses dimensions and precision.
enum { STREAMING_SCALE_LINEAR = 0, STREAMING_SCALE_SHARP_BILINEAR = 1 };
typedef struct {
  uint32_t size;   // provided by the viewer, leave unchanged
  uint32_t scale;  // STREAMING_SCALE_*; sharp only applies to enlarged axes
  uint32_t deband; // 0 off, 1..16 maximum neighbour difference in 8-bit codes
  uint32_t dither; // 0 off, 1..2 ordered dither amplitude in output codes
} StreamingEffectPlanV1;

// Bind video-draw/1 with "effectPlan":true and only "picture.effect".
// A list of claims is exclusive. With {"picture.effect":"stackable"}
// the viewer combines approved plans by the maximum of each field.
// Each contributes independently, without a peer callback or extra pass.
// Set base.size to sizeof(StreamingDrawPlanV1),
// capabilities to STREAMING_DRAW_PLAN and leave base.reset/layer/effect/viewport/redraw
// NULL. Called once after open with effective settings, and after any
// successful streaming_apply_setting_v1 opt-in. Return 0 on success.
// The viewer validates then caches a copy for this activation, including
// across timing resets. Other settings changes require another open.
typedef struct {
  StreamingDrawMediaV1 draw;
  int32_t (*plan)(void *, StreamingEffectPlanV1 *);
} StreamingDrawPlanV1;

enum { STREAMING_SOURCE_RGBA8 = 1, STREAMING_SOURCE_BGRA8 = 2 }; // premultiplied sRGB
typedef struct {
  uint32_t size, width, height, format;
  uint32_t stride;       // bytes per row of pixels
  const uint8_t *pixels; // top row first, valid until the next read or close
  void *view;            // alternatively a GPU view in the negotiated backend
  uint64_t id;           // must change with the pixels, or they are not uploaded
} StreamingSourceImageV1;

// Return 1 with the newest image, 0 if there is none yet, negative on error.
// Called once per drawn picture. Capture on your own thread. Never block here.
typedef int32_t (*StreamingSourceFn)(void *, uint64_t now_us, StreamingSourceImageV1 *);
typedef struct {
  StreamingMediaV1 base;
  StreamingSourceFn read;
} StreamingSourceMediaV1;
