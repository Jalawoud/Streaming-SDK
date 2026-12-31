// A real callback-based sink. Do not use a physical audio device in this
// regression. The operator's test process owns the SDL disk target.
#include "media_provider.h"
#include <SDL_audio.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

enum { FRAMES = 256, CHANNELS = 2 };
#ifdef FLOAT_OUTPUT
#define FORMAT AUDIO_F32SYS
#define IDENTIFIER "core.audio-output.periodf"
typedef float Sample;
#else
#define FORMAT AUDIO_S16SYS
#define IDENTIFIER "core.audio-output.period"
typedef int16_t Sample;
#endif

typedef struct {
    SDL_AudioDeviceID device;
    atomic_uint signal, calls;
} Sink;

static void SDLCALL render(void *opaque, Uint8 *data, int size) {
    Sink *sink = opaque;
    const unsigned phase = atomic_load(&sink->signal);
    memset(data, 0, (size_t)size);
    if (size != FRAMES * CHANNELS * sizeof(Sample) || !phase) return;
    for (unsigned i = 0; i < FRAMES; ++i) {
#ifdef FLOAT_OUTPUT
        // The SDK worker must clamp the out-of-range channel, not wrap it.
        const Sample pair[2] = {
            phase == 1 ? 0.125f : -0.25f,
            i % 2 ? 1.25f : -1.5f
        };
#else
        const Sample pair[2] = {
            phase == 1 ? 1111 : -2222,
            (int16_t)(17 * (int)i - 2000)
        };
#endif
        memcpy(data + i * sizeof(pair), pair, sizeof(pair));
    }
    atomic_fetch_add(&sink->calls, 1);
}

static void stop(void *context) {
    Sink *p = context;
    if (p) {
        if (p->device) SDL_CloseAudioDevice(p->device);
        free(p);
    }
    SDL_AudioQuit();
}

static void *start(const StreamingOpenV1 *open) {
    if (!open || open->channels != CHANNELS || open->rate != 48000 ||
        SDL_AudioInit(NULL)) return NULL;
    const char *name = SDL_GetCurrentAudioDriver();
    // The dedicated playback profile must still advertise isolation.
    // No isolated provider should ever see the broker's actual driver.
    const int isolated = (open->flags & STREAMING_OPEN_ISOLATED) != 0;
    if (!name || strcmp(name, isolated ? "streaming-broker" : "disk")) {
        stop(NULL);
        return NULL;
    }
    Sink *p = calloc(1, sizeof(*p));
    if (!p) { stop(NULL); return NULL; }
    atomic_init(&p->signal, 0);
    atomic_init(&p->calls, 0);
    const SDL_AudioSpec request = {
        .freq=48000, .format=FORMAT, .channels=CHANNELS, .samples=FRAMES,
        .callback=render, .userdata=p
    };
    SDL_AudioSpec response = {0};
    if (isolated) {
        SDL_AudioSpec invalid = request;
        invalid.samples = 1;
        if (SDL_OpenAudioDevice(NULL, 1, &request, NULL, 0) ||
            SDL_OpenAudioDevice("provider-choice", 0, &request, NULL, 0) ||
            SDL_OpenAudioDevice(NULL, 0, &invalid, NULL, 0)) {
            stop(p);
            return NULL;
        }
    }
    p->device = SDL_OpenAudioDevice(NULL, 0, &request, &response, 0);
    if (!p->device || response.samples != FRAMES || response.format != FORMAT ||
        response.size != FRAMES * CHANNELS * sizeof(Sample) ||
        SDL_GetAudioDeviceStatus(p->device) != SDL_AUDIO_PAUSED) {
        stop(p);
        return NULL;
    }
    return p;
}

static void reset(void *context) {
    Sink *p = context;
    SDL_PauseAudioDevice(p->device, 1);
    atomic_store(&p->signal, 0);
    atomic_store(&p->calls, 0);
}

static int32_t submit(void *context, const int16_t *pcm, uint32_t frames) {
    Sink *p = context;
    if (frames != 1 || pcm[0] != -pcm[1]) return -1;
    if (!pcm[0]) return atomic_load(&p->calls) >= 8 ? 0 : 1;
    if (pcm[0] < 1 || pcm[0] > 2 || atomic_load(&p->signal) ||
        SDL_GetAudioDeviceStatus(p->device) != SDL_AUDIO_PAUSED) return -1;
    atomic_store(&p->signal, (unsigned)pcm[0]);
    SDL_PauseAudioDevice(p->device, 0);
    return SDL_GetAudioDeviceStatus(p->device) == SDL_AUDIO_PLAYING ? 0 : -1;
}

STREAMING_MEDIA_EXPORT const StreamingMediaV1 *streaming_get_media_v1(void) {
    static const StreamingMediaV1 table = {
        .version=1, .size=sizeof(table), .id=IDENTIFIER, .contract="audio-output/1",
        .open=start, .close=stop, .reset=reset, .audio=submit
    };
    return &table;
}
