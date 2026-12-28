#import "StreamingPortableObjC.h"

@implementation VSPlane {
    NSData *_owner;
    BOOL _bytePlane;
    vs_plane _plane;
    NSThread *_thread;
    BOOL _live;
}

- (instancetype)initWithPlane:(vs_plane)plane borrowed:(BOOL)borrowed {
    if ((self = [super init])) {
        _plane = plane;
        if (borrowed) {
            _thread = NSThread.currentThread;
            _live = YES;
        }
    }
    return self;
}

+ (instancetype)bytes:(NSData *)data stride:(uint32_t)stride {
    vs_plane plane = {.stride = stride, .acquire_fence = -1};
    VSPlane *result = [[self alloc] initWithPlane:plane borrowed:NO];
    result->_bytePlane = YES;
    result->_owner = data;
    return result;
}

+ (instancetype)handle:(uint64_t)handle offset:(uint64_t)offset
                 stride:(uint32_t)stride acquireFence:(int32_t)fence {
    vs_plane plane = {.handle = handle, .offset = offset, .stride = stride, .acquire_fence = fence};
    return [[self alloc] initWithPlane:plane borrowed:NO];
}

- (NSUInteger)size { return _owner ? _owner.length : _plane.size; }
- (uint64_t)offset { return _plane.offset; }
- (uint32_t)stride { return _plane.stride; }

- (BOOL)withBytes:(void (NS_NOESCAPE ^)(const uint8_t *, NSUInteger))body {
    if (NSThread.currentThread != _thread || !_live || !_plane.data) return NO;
    body(_plane.data, _plane.size);
    return YES;
}

- (BOOL)withHandle:(void (NS_NOESCAPE ^)(uint64_t, int32_t))body {
    if (NSThread.currentThread != _thread || !_live || _plane.data) return NO;
    body(_plane.handle, _plane.acquire_fence);
    return YES;
}

- (BOOL)writePlane:(vs_plane *)output storage:(VSStorage)storage {
    if (_thread) return NO; // Never re-export a borrowed view.
    // Empty NSData can have a NULL address and would otherwise look like
    // a perfectly valid DMA-BUF descriptor with file descriptor zero.
    if (_bytePlane != (storage == VSStorageCPU)) return NO;
    *output = _plane;
    if (_bytePlane) {
        output->data = _owner.bytes;
        output->size = _owner.length;
    }
    return YES;
}

- (void)invalidate {
    _live = NO;
    _plane.data = NULL;
    _plane.handle = 0;
    _plane.acquire_fence = -1;
}
@end

@implementation VSMedia {
#if defined(__APPLE__)
    id _pixelBufferOwner;
#endif
}

- (instancetype)initWithMedia:(vs_media)media planes:(NSArray<VSPlane *> *)planes {
    if ((self = [super init])) {
        _kind = media.kind;
        _storage = media.storage;
        _sequence = media.sequence;
        _timestampNS = media.timestamp_ns;
        _width = media.width;
        _height = media.height;
        _format = media.format;
        _flags = media.flags;
        _modifier = media.modifier;
        _planes = [planes copy];
    }
    return self;
}

+ (instancetype)codedVideo:(NSData *)data codec:(VSCodec)codec flags:(VSVideoFlags)flags {
    vs_media video = {.kind = VS_CODED_VIDEO, .storage = VS_CPU, .format = codec, .flags = flags};
    return [[self alloc] initWithMedia:video planes:@[[VSPlane bytes:data stride:0]]];
}

+ (instancetype)opus:(NSData *)data {
    vs_media opus = {.kind = VS_OPUS, .storage = VS_CPU};
    return [[self alloc] initWithMedia:opus planes:@[[VSPlane bytes:data stride:0]]];
}

+ (instancetype)rawVideo:(NSArray<VSPlane *> *)planes storage:(VSStorage)storage
                   width:(uint32_t)width height:(uint32_t)height format:(uint32_t)format
                modifier:(uint64_t)modifier {
    vs_media video = {.kind = VS_RAW_VIDEO, .storage = storage, .width = width, .height = height,
                      .format = format, .modifier = modifier};
    return [[self alloc] initWithMedia:video planes:planes];
}

#if defined(__APPLE__)
static uint32_t VSPixelFormatForBuffer(CVPixelBufferRef buffer) {
    switch (CVPixelBufferGetPixelFormatType(buffer)) {
        case kCVPixelFormatType_32RGBA: return VSPixelRGBA8;
        case kCVPixelFormatType_32BGRA: return VSPixelBGRA8;
        case kCVPixelFormatType_64RGBAHalf: return VSPixelRGBA16Float;
        case kCVPixelFormatType_420YpCbCr8Planar:
        case kCVPixelFormatType_420YpCbCr8PlanarFullRange: return VSPixelI420;
        case kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange:
        case kCVPixelFormatType_420YpCbCr8BiPlanarFullRange: return VSPixelNV12;
        case kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange:
        case kCVPixelFormatType_420YpCbCr10BiPlanarFullRange: return VSPixelP010;
        default: return 0;
    }
}

+ (instancetype)pixelBuffer:(CVPixelBufferRef)buffer {
    if (!buffer) return nil;
    uint32_t format = VSPixelFormatForBuffer(buffer);
    if (!format) return nil;
    size_t w = CVPixelBufferGetWidth(buffer), h = CVPixelBufferGetHeight(buffer);
    if (w > UINT32_MAX || h > UINT32_MAX) return nil;
    VSPlane *plane = [VSPlane handle:(uintptr_t)buffer offset:0 stride:0 acquireFence:-1];
    VSMedia *media = [self rawVideo:@[plane] storage:VSStorageCVPixelBuffer
                              width:(uint32_t)w height:(uint32_t)h format:format modifier:0];
    media->_pixelBufferOwner = (__bridge id)buffer;
    return media;
}

- (BOOL)withPixelBuffer:(void (NS_NOESCAPE ^)(CVPixelBufferRef))body {
    if (_storage != VSStorageCVPixelBuffer) return NO;
    __block BOOL delivered = NO;
    [_planes.firstObject withHandle:^(uint64_t handle, int32_t fence) {
        (void)fence;
        CVPixelBufferRef buffer = (CVPixelBufferRef)(uintptr_t)handle;
        if (VSPixelFormatForBuffer(buffer) == self.format &&
            CVPixelBufferGetWidth(buffer) == self.width && CVPixelBufferGetHeight(buffer) == self.height) {
            body(buffer);
            delivered = YES;
        }
    }];
    return delivered;
}
#endif

+ (instancetype)borrowedMedia:(const vs_media *)input {
    NSMutableArray *planes = [NSMutableArray arrayWithCapacity:input->plane_count];
    for (size_t i = 0; i < input->plane_count; ++i)
        [planes addObject:[[VSPlane alloc] initWithPlane:input->planes[i] borrowed:YES]];
    return [[self alloc] initWithMedia:*input planes:planes];
}

- (void)invalidate {
    for (VSPlane *plane in _planes) [plane invalidate];
}

- (BOOL)writeMedia:(vs_media *)output planes:(vs_plane *)planes {
    if (_planes.count == 0 || _planes.count > VS_MAX_PLANES) return NO;
    for (NSUInteger i = 0; i < _planes.count; ++i)
        if (![_planes[i] writePlane:&planes[i] storage:_storage]) return NO;
    *output = (vs_media){.kind = _kind, .storage = _storage, .sequence = _sequence,
                         .timestamp_ns = _timestampNS, .width = _width, .height = _height,
                         .format = _format, .flags = _flags, .modifier = _modifier,
                         .planes = planes, .plane_count = _planes.count};
    return YES;
}
@end
