/* Headless presenter fixture. It checks metadata, calls and pixel bytes.
   No GPU objects are created or imported. */
#define _POSIX_C_SOURCE 200809L
#define STREAMING_PEER_BUILD_FIXTURE
#include "slots.h"
#include "streaming_portable.h"
#include <limits.h>
#include "draw_provider.h"
#include "plugin_api.h"
#include "repair_provider.h"
#include "plugin_pacing.h"
#include <assert.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <fcntl.h>
#include <unistd.h>
#include <sys/mman.h>
#endif

extern const StreamingMediaV1 *streaming_get_media_v1(void);
extern const StreamingPacingV1 *streaming_get_pacing_v1(void);

static void *rgba_open(const StreamingOpenV1 *info) {
    if (info->window || info->size != sizeof(*info) || info->width != 2 || info->height != 2 ||
        info->flags != (STREAMING_RENDER_RGBA | STREAMING_RENDER_DECODE_OUTPUT)) return NULL;
    return malloc(1);
}
static int32_t rgba_submit(void *ctx, const uint8_t *bytes, size_t len,
                           const StreamingFrameMeta *meta, uint64_t id, uint32_t overlay) {
    const StreamingRenderPixelsV1 *target = (const StreamingRenderPixelsV1 *)meta;
    if (!ctx || !target || id != 42 || len != 6 || target->frame.decoder_output_us != 99 ||
        target->bytes != 16 || target->stride != 8 || !target->rgba) return -1;
    for (unsigned i = 0; i < 4; ++i) {
        uint8_t *p = target->rgba + 4 * i;
        if (p[0] || p[1] || p[2] || p[3]) return -1;
        p[0] = bytes[i]; p[1] = bytes[4]; p[2] = bytes[5]; p[3] = 255;
    }
    return overlay ? 1 : 0;
}
static const StreamingMediaV1 *rgba_entry(void) {
    static const StreamingMediaV1 table = {
        .version = STREAMING_MEDIA_ABI, .size = sizeof table, .id = "core.video-render.rgba",
        .contract = "video-render/1", .capabilities = STREAMING_RENDER_RGBA | STREAMING_RENDER_DECODE_OUTPUT,
        .open = rgba_open, .close = free, .submit = rgba_submit
    };
    return &table;
}

static uint32_t device, window, owner;
static unsigned lines;
static void label(void *ctx, const char *text, int x, int y, uint32_t color) {
    /* The renderer wrote the luma byte to the window and released the
       application owner exactly once before the pacing policy took over. */
    assert(window == 'a' + 1 && owner == 1);
    assert(ctx == &lines && !lines && !strcmp(text, "sample"));
    assert(x == 10111 && y == 12 && color == 0);
    ++lines;
}
static void line(void *ctx, int x1, int y1, int x2, int y2, uint32_t color, int width) {
    assert(ctx == &lines && lines == 1);
    assert(x1 == -1 && y1 == 2 && x2 == 3 && y2 == 4 && color == 0x123456 && width == 2);
    ++lines;
}

static const StreamingImageV1 pictures[] = {
    {.kind=STREAMING_IMAGE_PICTURE, .id=19, .width=4, .height=2, .content={0,0,1,1}},
    {.kind=STREAMING_IMAGE_SOURCE, .id=21, .name="core.video-source.test", .width=2, .height=2,
     .content={0,0,1,1}},
};
static const StreamingFrameMeta metadata = {0};
static const StreamingDrawFrameV1 frame = {
    .size=sizeof frame, .id=12, .frame=&metadata, .width=4, .height=2, .context=&device,
    .images=pictures, .image_count=2, .image_size=sizeof(StreamingImageV1)
};
static void *start(const StreamingOpenV1 *open) {
    assert(open->size >= sizeof(StreamingDrawOpenV1) && open->width == 4 && open->height == 2);
    const StreamingDrawOpenV1 *draw = (const StreamingDrawOpenV1 *)open;
    assert(draw->device == &device && draw->backend == STREAMING_DRAW_OPENGL);
    return draw->device;
}
static void finish(void *ctx) { assert(ctx == &device); }
static int32_t effect(void *ctx, const StreamingDrawFrameV1 *f) {
    assert(ctx == &device && f == &frame && f->id == 12);
    return streaming_find_image(f, STREAMING_IMAGE_PICTURE, NULL)->id == 19;
}
static int32_t layer(void *ctx, const StreamingDrawFrameV1 *f, StreamingLayerV1 *out) {
    assert(ctx == &device && f == &frame && out->flags == STREAMING_LAYER_FOCUS);
    assert(out->area[0] == 0.25f && out->area[2] == 0.75f);
    out->flags |= STREAMING_LAYER_POINTER;
    out->area[2] = 0.5f;
    return 1;
}
static void viewport(void *ctx, StreamingViewportV1 *out) {
    assert(ctx == &device);
    out->source[0] = 0.25f;
    out->source[2] = 0.5f;
}
static int32_t redraw(void *ctx, uint64_t now) {
    assert(ctx == &device);
    return now == 812;
}
static const StreamingMediaV1 *drawer(void) {
    static const StreamingDrawMediaV1 table = {
        .base={.version=STREAMING_MEDIA_ABI, .size=sizeof table, .id="core.video-draw.test",
               .contract="video-draw/1", .open=start, .close=finish},
        .effect=effect, .layer=layer, .viewport=viewport, .redraw=redraw,
    };
    return &table.base;
}
static int32_t read_image(void *ctx, uint64_t now, StreamingSourceImageV1 *out) {
    static const uint8_t rgba[] = "\0\xff\n12345PADDING!ABCDEFGH";
    assert(ctx == &device && out->size >= sizeof *out);
    if (!now) return 0;
    *out = (StreamingSourceImageV1){.size=sizeof *out, .width=2, .height=2, .id=21,
                             .format=STREAMING_SOURCE_RGBA8, .stride=16, .pixels=rgba};
    return 1;
}
static const StreamingMediaV1 *source(void) {
    static const StreamingSourceMediaV1 table = {
        .base={.version=STREAMING_MEDIA_ABI, .size=sizeof table, .id="core.video-source.test",
               .contract="video-source/1", .open=start, .close=finish},
        .read=read_image,
    };
    return &table.base;
}

/* Supply native presenter storage for the direct repair path. The provider
   receives no Vulkan handles and proposes one slot at the negotiated phase. */
static StreamingVulkanRepairScheduleV1 schedules[3];
static StreamingRepairFrameV1 frames[3];
static unsigned offered, planned;
#ifdef _WIN32
/* Opaque, host-owned test tokens only. No graphics API dereferences these. */
static unsigned repair_device, immediate, back_buffer, render_view;
#endif

static void *repair_open(const StreamingOpenV1 *open) {
    const StreamingRepairOpenV1 *args = (const StreamingRepairOpenV1 *)open;
    assert(open->size >= sizeof *args && args->interval_tolerance_us == 500);
#ifdef _WIN32
    if (open->width == 32) {
        assert(!open->flags && args->device == &repair_device);
        return &planned;
    }
#endif
    assert(!args->device && (open->flags & STREAMING_REPAIR_VULKAN_FSR));
    if (open->width == 32) return &planned;
    return &offered;
}
static void repair_reset(void *ctx) { *(unsigned *)ctx = 0; }
static int32_t plan_slot(const StreamingRepairFrameV1 *slot, uint32_t *rtp) {
    assert(slot->id == UINT64_C(9007199254740993) && slot->epoch == 42);
    assert(slot->frame->tags[0] == 17 && slot->frame->reassembled_us == 100);
    assert(slot->now_us == 4000 && slot->previous_target_us == 2000);
    assert(slot->schedule && slot->schedule->decoded_us == 3800);
    assert(slot->schedule->refresh_us == 8333 && !slot->schedule->target_us && !*rtp);
#ifdef _WIN32
    assert(slot->size == sizeof(StreamingDxgiRepairFrameV1));
    assert(slot->context == &immediate && slot->back == &back_buffer && slot->target == &render_view);
    assert(((const StreamingDxgiRepairFrameV1 *)slot)->overlap_us == 301);
#else
    assert(slot->size == sizeof(StreamingAdaptiveRepairFrameV1));
    assert(!slot->context && !slot->back && !slot->target);
    const StreamingGpuRepairFrameV1 *gpu = &((const StreamingAdaptiveRepairFrameV1 *)slot)->base;
    assert(gpu->base.wayland.adaptive && gpu->overlap_us == 301);
    assert(gpu->gpu_decode_us == 450 && gpu->gpu_draw_us == 870 && gpu->handoff_us == 2900);
    assert(gpu->earliest_us && !*gpu->earliest_us && gpu->base.stall);
    *gpu->earliest_us = 4800;
    gpu->base.stall->wait_us = 10000;
    gpu->base.stall->fraction = 1.625f;
    ((StreamingVulkanRepairScheduleV1 *)slot->schedule)->fraction = 1.125f;
#endif
    slot->schedule->target_us = 10000 + ++planned;
    slot->schedule->source_period_us = 16667;
    if (!slot->frame->tags[1]) return 0;
    *rtp = slot->frame->tags[1] + 1;
    return 1;
}
static int32_t repair_slot(void *ctx, const StreamingRepairFrameV1 *slot, uint32_t *rtp) {
    if (ctx == &planned) return plan_slot(slot, rtp);
    unsigned index = (*(unsigned *)ctx)++;
    assert(index < 3 && slot == &frames[index] && slot->frame == &metadata);
    assert(slot->id == 70 + index && slot->schedule == &schedules[index].base);
    assert(slot->schedule->refresh_us == 8333 && !slot->schedule->target_us);
    if (index == 2) return -1;
    slot->schedule->source_period_us = 16667;
    slot->schedule->target_us = slot->now_us + 250;
    if (index == 1) return 0;
    ((StreamingVulkanRepairScheduleV1 *)slot->schedule)->fraction = 0.5f;
    *rtp = 1477;
    return 1;
}
static void repair_close(void *ctx) {
    if (ctx == &planned) {
        assert(planned == 2);
        return;
    }
    assert(*(unsigned *)ctx == 3);
    assert(schedules[0].base.target_us == 9250 && schedules[0].fraction == 0.5f);
    assert(schedules[1].base.target_us == 9251 && !schedules[1].fraction);
    assert(!schedules[2].base.target_us);
}
static const StreamingMediaV1 *repair_entry(void) {
    static const StreamingRepairMediaV1 table = {
        .base={.version=STREAMING_MEDIA_ABI, .size=sizeof table, .id="core.video-repair.test",
               .contract="video-repair/1", .open=repair_open, .close=repair_close,
               .reset=repair_reset, .capabilities=STREAMING_REPAIR_VULKAN_FSR},
        .repair=repair_slot,
    };
    return &table.base;
}

extern vs_status streaming_plugin_v1(uint32_t, size_t, vs_plugin *);
static vs_plugin *transfer;
static void check_claim(void) { assert(!transfer); }

#ifndef _WIN32
static int descriptors[2] = {-1, -1};
static void close_descriptors(void) {
    for (unsigned i = 0; i < 2; ++i) {
        if (descriptors[i] >= 0) assert(close(descriptors[i]) == 0);
    }
}

#endif
const PeerSlot *peer_slot(size_t index) {
    static StreamingMediaEntryV1 render = streaming_get_media_v1, draw = drawer, read = source;
    static StreamingMediaEntryV1 repair = repair_entry, rgba = rgba_entry;
    static StreamingGetPacingV1 policy = streaming_get_pacing_v1;
    static const StreamingGraphCanvas canvas = {&lines, label, line};
    static const StreamingApiV1 api = {2, sizeof api};
    static const StreamingImportV1 imports = {sizeof imports, "local", "1.0.0", "example", "2.0.0", &api};
    static StreamingSupportedV1 next = {
        sizeof next, "core.video-draw.test", "video-draw/1", "1.0.0", NULL, &device
    };
    static const PeerSlot slots[] = {
        {"render", "native.media.entry", &render, sizeof render},
        {"rgba", "native.media.entry", &rgba, sizeof rgba},
        {"draw", "native.media.entry", &draw, sizeof draw},
        {"source", "native.media.entry", &read, sizeof read},
        {"repair", "native.media.entry", &repair, sizeof repair},
#ifdef _WIN32
        {"renderer", "repair.d3d11.device", &repair_device, 0},
        {"immediate", "repair.d3d11.context", &immediate, 0},
        {"back", "repair.d3d11.back", &back_buffer, 0},
        {"view", "repair.d3d11.target", &render_view, 0},
#endif
        {"reconstruct", "repair.vulkan.frame", &frames[0], sizeof frames[0]},
        {"original", "repair.vulkan.frame", &frames[1], sizeof frames[1]},
        {"reject", "repair.vulkan.frame", &frames[2], sizeof frames[2]},
        {"policy", "native.pacing.entry", &policy, sizeof policy},
        {"canvas", "pacing.canvas", &canvas, sizeof canvas},
        {"window", "video.window", &window, 0},
        {"owner", "video.owner", &owner, 0},
        {"device", "draw.opengl.device", &device, 0},
        {"frame", "draw.opengl.frame", &frame, sizeof frame},
        {"imports", "native.imports", &imports, sizeof imports},
        {"next", "native.supported", &next, sizeof next},
    };
    const char *mode = getenv("STREAMING_TEST_RESOURCES");
    if (!mode) return NULL;
    if (!strcmp(mode, "managers")) {
        static const PeerSlot item = {"frame", "operation.item", &owner, 0};
        return index == 0 ? &item : NULL;
    }
    if (!strcmp(mode, "bridge")) {
        static const PeerSlot payload = {"blob", "bytes", "a\0b", 3};
        return index == 0 ? &payload : NULL;
    }
#ifndef _WIN32
    if (!strcmp(mode, "hdr")) {
        /* Only the private CPU fixture may access this test allocation.
           The runner verifies the packed output in the shared file. */
        static uint32_t pixels[16 * 16];
        static PeerSlot images[] = {
            {"gpu", "cuda.context", &device, 0},
            {"work", "cuda.frame", &owner, 0},
            {"sdr", "cuda.rgba8", pixels, sizeof pixels},
            {"pq", "cuda.rgb10a2", NULL, sizeof pixels},
        };
        if (index == 0) {
            memset(pixels, 0x34, sizeof pixels);
            int fd = open("hdr-output", O_RDWR | O_CLOEXEC);
            assert(fd >= 0);
            images[3].address = mmap(NULL, sizeof pixels, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
            assert(images[3].address != MAP_FAILED);
            assert(close(fd) == 0);
        }
        return index < sizeof images / sizeof images[0] ? &images[index] : NULL;
    }
#endif
    if (!strcmp(mode, "scheduling")) {
        /* The host declines every priority change. The device factory
           returns a binary receipt without creating a real device. */
        static const PeerSlot policy[] = {
            {"startup", "scheduling.host", &owner, 0},
            {"device", "scheduling.device", &device, 0},
        };
        return index < 2 ? &policy[index] : NULL;
    }
    if (!strcmp(mode, "diagnostics")) {
        static const PeerSlot backend = {"backend", "provider.owner", &owner, 0};
        return index == 0 ? &backend : NULL;
    }
    if (!strcmp(mode, "encoder")) {
        /* Opaque ownership tokens. No graphics operations on these addresses. */
        static const PeerSlot owners[] = {
            {"screen", "d3d11.texture", &window, 0},
            {"ready", "d3d11.fence", &owner, 0},
        };
        return index < 2 ? &owners[index] : NULL;
    }
    if (!strcmp(mode, "portable.factory")) {
        static const vs_entry_fn factory = streaming_plugin_v1;
        static const PeerSlot slot = {"linked", "portable.factory", &factory, sizeof factory};
        return index ? NULL : &slot;
    }
    if (!strcmp(mode, "portable.library")) {
        /* The harness owns the current directory and pins its test library. */
        if (index) return NULL;
#ifdef _WIN32
        wchar_t wide[32768];
        static char path[4 * 32768];
        const DWORD size = GetFullPathNameW(L"session.dll", 32768, wide, NULL);
        assert(size > 0 && size < 32768);
        assert(WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, wide, -1,
                                   path, sizeof path, NULL, NULL) > 0);
#else
        static char path[PATH_MAX];
        assert(getcwd(path, sizeof path));
        assert(strlen(path) + sizeof "/session.so" <= sizeof path);
        strcat(path, "/session.so");
#endif
        static PeerSlot library = {"approved", "portable.library", path, 0};
        library.length = strlen(path);
        return &library;
    }
    if (!strcmp(mode, "portable.table")) {
        static vs_plugin table;
        static const PeerSlot slot = {"linked", "portable.table", &transfer, sizeof transfer};
        if (index) return NULL;
        assert(streaming_plugin_v1(VS_ABI_VERSION, sizeof table, &table) == VS_OK);
        transfer = &table;
        assert(atexit(check_claim) == 0);
        return &slot;
    }
#ifndef _WIN32
    if (!strcmp(mode, "portable") || !strcmp(mode, "session")) {
        if (!strcmp(mode, "session") && index == 2) {
            /* Only the test listener compiled in this private directory. */
            static char path[PATH_MAX];
            static PeerSlot library = {"approved", "portable.library", path, 0};
            assert(getcwd(path, sizeof path));
            assert(strlen(path) + sizeof "/session.so" <= sizeof path);
            strcat(path, "/session.so");
            library.length = strlen(path);
            return &library;
        }
        /* The observer only reads metadata. Check private descriptor duplication
           and fence naming without DMA-BUF import or access to any device. */
        static PeerSlot buffers[] = {{"plane", "dmabuf.fd", NULL, 0}, {"ready", "sync.fd", NULL, 0}};
        if (index >= 2) return NULL;
        if (!index) assert(atexit(close_descriptors) == 0);
        int fd = descriptors[index] = open("/dev/null", O_RDONLY | O_CLOEXEC);
        assert(fd >= 0);
        buffers[index].address = (const void *)((uintptr_t)fd + 1);
        return &buffers[index];
    }
#endif
    assert(!strcmp(mode, "native"));
    if (index == 0) {
        next.table = drawer();
        for (unsigned i = 0; i < 3; ++i) {
            schedules[i].base.refresh_us = 8333;
            frames[i] = (StreamingRepairFrameV1){.size=sizeof frames[i], .id=70+i, .frame=&metadata,
                                          .now_us=9000+i, .schedule=&schedules[i].base};
        }
    }
    return index < sizeof slots / sizeof slots[0] ? &slots[index] : NULL;
}
