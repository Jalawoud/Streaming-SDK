// The broker owns the window, drawable, decoded planes and UI. Only the
// dedicated PQ output of the selected effect can cross the worker boundary.
#define GL_SILENCE_DEPRECATION
#import <Cocoa/Cocoa.h>
#import <Metal/Metal.h>
#import <QuartzCore/QuartzCore.h>
#include <SDL.h>
#include <SDL_syswm.h>
#include "apple_surface.h"
#include <atomic>
#include <memory>

@interface StreamingEDRView : NSView
@end
@implementation StreamingEDRView
- (NSView *)hitTest:(NSPoint)point {
  return nil;
}
@end

namespace {
constexpr char shader[] = R"MSL(
#include <metal_stdlib>
using namespace metal;
struct Vertex { float4 pos [[position]]; float2 uv; };
vertex Vertex full_screen(uint id [[vertex_id]]) {
    float2 v = float2((id<<1)&2,id&2);
    return {float4(2*v-1,0,1),float2(v.x,1-v.y)};
}
float3 linear2020(float3 rgb) {
    rgb = saturate(rgb);
    float3 c = select(pow((rgb + 0.055f)/1.055f,2.4f),rgb/12.92f,rgb<=0.04045f);
    return float3x3(float3(.627404,.069097,.016391),
                    float3(.329283,.919540,.088013),
                    float3(.043313,.011363,.895596)) * c;
}
float3 st2084(float3 pq) {
    float3 p = pow(saturate(pq),32.0f/2523);
    return 100.0f*pow(max(p-3424.0f/4096,0.0f)/(2413.0f/128-2392.0f/128*p),16384.0f/2610);
}
fragment half4 compose(Vertex v [[stage_in]], texture2d<float> y [[texture(0)]],
        texture2d<float> u [[texture(1)]],texture2d<float> cr [[texture(2)]],
        texture2d<float> picture [[texture(3)]], texture2d<float> ui [[texture(4)]],
        constant uint4 &flags [[buffer(0)]]) {
    constexpr sampler s(coord::normalized, address::clamp_to_edge, filter::linear);
    float2 gl = float2(v.uv.x,1-v.uv.y);
    float3 rgb;
    if (flags.x) {
        rgb = picture.sample(s,gl).rgb;
        rgb = select(float3(0),rgb,isfinite(rgb));
    } else {
        float3 samples = float3(y.sample(s,v.uv).r,u.sample(s,v.uv).r,cr.sample(s,v.uv).r)*65535;
        float3 yuv = flags.y ? (samples-float3(0,512,512))/1023 :
            (samples-float3(64,512,512))/float3(876,896,896);
        rgb = yuv.x + (flags.z ?
            float3(1.4746*yuv.z,-.164553*yuv.y-.571353*yuv.z,1.8814*yuv.y) :
            float3(1.5748*yuv.z,-.187324*yuv.y-.468124*yuv.z,1.8556*yuv.y));
    }
    float3 linear = flags.z ? st2084(rgb) : linear2020(rgb);
    if (flags.w) {
        float4 a = ui.sample(s,gl);
        linear = mix(linear,linear2020(a.rgb/max(a.a,1e-6f)),a.a);
    }
    return half4(half3(linear),1);
}
)MSL";

struct View {
  StreamingEDRView *view;
  CAMetalLayer *layer;
  id<MTLDevice> device;
  id<MTLCommandQueue> queue;
  id<MTLRenderPipelineState> pipeline;
  id<MTLTexture> planes[3], picture, ui;
  AppleSurface overlay;
  bool hdr = false, filtered = false, visible = false;
  bool diagnostics = getenv("STREAMING_METAL_DIAGNOSTICS") != nullptr;
  uint64_t frames = 0;
  std::shared_ptr<std::atomic<uint64_t>> shown = std::make_shared<std::atomic<uint64_t>>(0);

  ~View() { [view removeFromSuperview]; }

  bool open(SDL_Window *window) {
    SDL_SysWMinfo info{};
    SDL_VERSION(&info.version);
    if (![NSThread isMainThread] || !SDL_GetWindowWMInfo(window, &info) || info.subsystem != SDL_SYSWM_COCOA)
      return false;
    NSView *parent = info.info.cocoa.window.contentView;
    device = MTLCreateSystemDefaultDevice();
    queue = [device newCommandQueue];
    if (!parent || !queue)
      return false;
    NSError *error = nil;
    MTLCompileOptions *options = [MTLCompileOptions new];
    options.fastMathEnabled = NO;
    id<MTLLibrary> lib = [device newLibraryWithSource:[NSString stringWithUTF8String:shader]
                                              options:options
                                                error:&error];
    if (!lib) {
      NSLog(@"Metal shader: %@", error);
      return false;
    }
    MTLRenderPipelineDescriptor *desc = [MTLRenderPipelineDescriptor new];
    desc.vertexFunction = [lib newFunctionWithName:@"full_screen"];
    desc.fragmentFunction = [lib newFunctionWithName:@"compose"];
    desc.colorAttachments[0].pixelFormat = MTLPixelFormatRGBA16Float;
    pipeline = [device newRenderPipelineStateWithDescriptor:desc error:&error];
    if (!pipeline) {
      NSLog(@"Metal pipeline: %@", error);
      return false;
    }

    layer = [CAMetalLayer layer];
    layer.device = device;
    layer.pixelFormat = MTLPixelFormatRGBA16Float;
    layer.framebufferOnly = !diagnostics;
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceExtendedLinearITUR_2020);
    if (!space)
      return false;
    layer.colorspace = space;
    CGColorSpaceRelease(space);
    layer.wantsExtendedDynamicRangeContent = YES;
    if (@available(macOS 10.15, *)) {
      layer.EDRMetadata = [CAEDRMetadata HDR10MetadataWithDisplayInfo:nil
                                                          contentInfo:nil
                                                   opticalOutputScale:100];
    } else
      return false;
    view = [[StreamingEDRView alloc] initWithFrame:parent.bounds];
    view.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    view.layer = layer;
    view.wantsLayer = YES;
    [parent addSubview:view];
    fprintf(stderr, "[metal] EDR RGBA16Float extended-linear BT.2020 reference=100 nits\n");
    return view != nil;
  }

  id<MTLTexture> wrap(IOSurfaceRef surface, MTLPixelFormat fmt) {
    auto d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:fmt
                                                                width:IOSurfaceGetWidth(surface)
                                                               height:IOSurfaceGetHeight(surface)
                                                            mipmapped:NO];
    d.usage = MTLTextureUsageShaderRead;
    d.storageMode = MTLStorageModeShared;
    return [device newTextureWithDescriptor:d iosurface:surface plane:0];
  }

  bool upload(const uint8_t *bytes, size_t len, uint32_t w, uint32_t h, bool full) {
    if (!w || !h || w > 16384 || h > 16384)
      return false;
    size_t cw = full ? w : (w + 1) / 2, ch = full ? h : (h + 1) / 2;
    if (len != 2 * (size_t(w) * h + 2 * cw * ch))
      return false;
    for (int i = 0; i < 3; ++i) {
      size_t x = i ? cw : w, y = i ? ch : h;
      if (planes[i].width != x || planes[i].height != y) {
        auto d = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatR16Unorm
                                                                    width:x
                                                                   height:y
                                                                mipmapped:NO];
        d.storageMode = MTLStorageModeShared;
        d.usage = MTLTextureUsageShaderRead;
        planes[i] = [device newTextureWithDescriptor:d];
        if (!planes[i])
          return false;
      }
      [planes[i] replaceRegion:MTLRegionMake2D(0, 0, x, y) mipmapLevel:0 withBytes:bytes bytesPerRow:2 * x];
      bytes += 2 * x * y;
    }
    return true;
  }

  bool captureUI(unsigned w, unsigned h) {
    if (ui.width != w || ui.height != h) {
      ui = nil;
      if (!overlay.create(w, h, false) || !overlay.attach())
        return false;
      ui = wrap(overlay.surface, MTLPixelFormatBGRA8Unorm);
      if (!ui)
        return false;
    }
    GLint saved = 0;
    glGetIntegerv(GL_FRAMEBUFFER_BINDING_EXT, &saved);
    glPushAttrib(GL_SCISSOR_BIT | GL_COLOR_BUFFER_BIT);
    glDisable(GL_SCISSOR_TEST);
    glBindFramebufferEXT(GL_DRAW_FRAMEBUFFER_EXT, overlay.fbo);
    glBlitFramebufferEXT(0, 0, w, h, 0, 0, w, h, GL_COLOR_BUFFER_BIT, GL_NEAREST);
    glBindFramebufferEXT(GL_FRAMEBUFFER_EXT, saved);
    glPopAttrib();
    glFinish();
    return !glGetError();
  }

  bool submit(const uint8_t *bytes, size_t len, uint32_t w, uint32_t h, bool full, bool range, bool hud) {
    NSSize size = [view convertSizeToBacking:view.bounds.size];
    if (size.width < 1 || size.height < 1)
      return true;
    if (size.width > 16384 || size.height > 16384)
      return false;
    if (!CGSizeEqualToSize(layer.drawableSize, size))
      layer.drawableSize = size;
    if (!filtered && !upload(bytes, len, w, h, full))
      return false;
    if ((visible || hud) && !captureUI(size.width, size.height))
      return false;
    id<CAMetalDrawable> out = [layer nextDrawable];
    if (!out)
      return false;
    auto cmd = [queue commandBuffer];
    auto pass = [MTLRenderPassDescriptor renderPassDescriptor];
    auto color = pass.colorAttachments[0];
    color.texture = out.texture;
    color.loadAction = MTLLoadActionDontCare;
    color.storeAction = MTLStoreActionStore;
    auto enc = [cmd renderCommandEncoderWithDescriptor:pass];
    if (!enc)
      return false;
    [enc setRenderPipelineState:pipeline];
    for (int i = 0; i < 3; ++i)
      [enc setFragmentTexture:filtered ? picture : planes[i] atIndex:i];
    [enc setFragmentTexture:filtered ? picture : planes[0] atIndex:3];
    [enc setFragmentTexture:(visible || hud) ? ui : (filtered ? picture : planes[0]) atIndex:4];
    uint32_t flags[] = {filtered, range, hdr, visible || hud};
    [enc setFragmentBytes:flags length:sizeof(flags) atIndex:0];
    [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:0 vertexCount:3];
    [enc endEncoding];

    // Opt-in diagnostic reads one scanline before display color management.
    id<MTLBuffer> sample = nil;
    const NSUInteger width = out.texture.width;
    if (diagnostics && frames % 60 == 0) {
      size_t stride = (width * 8 + 255) & ~size_t(255);
      sample = [device newBufferWithLength:stride options:MTLResourceStorageModeShared];
      if (!sample)
        return false;
      auto blit = [cmd blitCommandEncoder];
      [blit copyFromTexture:out.texture
                       sourceSlice:0
                       sourceLevel:0
                      sourceOrigin:MTLOriginMake(0, out.texture.height / 2, 0)
                        sourceSize:MTLSizeMake(width, 1, 1)
                          toBuffer:sample
                 destinationOffset:0
            destinationBytesPerRow:stride
          destinationBytesPerImage:stride];
      [blit endEncoding];
    }
    auto counter = shown;
    if (diagnostics)
      [out addPresentedHandler:^(id<MTLDrawable> d) {
        if (d.presentedTime > 0)
          ++*counter;
      }];
    // Only one surface is lent to this worker. Finish sampling it before
    // another callback can render into it. Presentation remains async.
    auto done = dispatch_semaphore_create(0);
    [cmd addCompletedHandler:^(id<MTLCommandBuffer>) {
      dispatch_semaphore_signal(done);
    }];
    [cmd presentDrawable:out];
    [cmd commit];
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 500 * NSEC_PER_MSEC)) ||
        cmd.status != MTLCommandBufferStatusCompleted)
      return false;
    ++frames;
    if (sample) {
      auto row = static_cast<const __fp16 *>(sample.contents);
      NSScreen *screen = view.window.screen;
      fprintf(
          stderr,
          "[metal] frame=%llu presented=%llu path=%s pq=%d overlay=%d headroom=%.3f potential=%.3f linearR=",
          (unsigned long long)frames, (unsigned long long)shown->load(), filtered ? "IOSurface" : "planes",
          hdr, visible || hud, screen.maximumExtendedDynamicRangeColorComponentValue,
          screen.maximumPotentialExtendedDynamicRangeColorComponentValue);
      for (unsigned i = 0; i < 8; ++i)
        fprintf(stderr, "%s%.4f", i ? "," : "", double(row[4 * ((2 * i + 1) * width / 16)]));
      fprintf(stderr, "\n");
    }
    return true;
  }
};
// Only the current synchronous draw callback can offer a surface.
thread_local View *pending = nullptr;
} // namespace

extern "C" void *streaming_metal_open(SDL_Window *window) {
  @autoreleasepool {
    auto view = std::make_unique<View>();
    return view->open(window) ? view.release() : nullptr;
  }
}
extern "C" bool streaming_metal_begin(View *v, bool hdr) {
  if (pending || !CGLGetCurrentContext())
    return false;
  glPushAttrib(GL_SCISSOR_BIT | GL_COLOR_BUFFER_BIT);
  glDisable(GL_SCISSOR_TEST);
  glColorMask(GL_TRUE, GL_TRUE, GL_TRUE, GL_TRUE);
  glClearColor(0, 0, 0, 0);
  glClear(GL_COLOR_BUFFER_BIT);
  glPopAttrib();
  if (glGetError())
    return false;
  v->hdr = hdr;
  v->visible = v->filtered = false;
  pending = v;
  return true;
}
extern "C" int streaming_metal_active() { return pending != nullptr; }
extern "C" bool streaming_metal_pq() { return pending && pending->hdr; }
extern "C" void streaming_metal_overlay() {
  if (pending)
    pending->visible = true;
}
extern "C" bool streaming_metal_take(IOSurfaceRef surface) {
  if (!streaming_metal_pq() || pending->filtered || IOSurfaceGetPixelFormat(surface) != 'RGhA')
    return false;
  @autoreleasepool {
    if (pending->picture.iosurface != surface)
      pending->picture = pending->wrap(surface, MTLPixelFormatRGBA16Float);
    pending->filtered = pending->picture != nil;
    return pending->filtered;
  }
}
extern "C" bool streaming_metal_present(View *v, const uint8_t *bytes, size_t len, uint32_t w, uint32_t h,
                                        bool full, bool range, bool hud) {
  if (pending != v)
    return false;
  pending = nullptr;
  @autoreleasepool {
    return v->submit(bytes, len, w, h, full, range, hud);
  }
}
extern "C" void streaming_metal_close(View *v) {
  if (pending == v)
    pending = nullptr;
  @autoreleasepool {
    delete v;
  }
}
