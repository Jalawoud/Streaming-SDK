// Optional Wayland diagnostics. Only the tracker publishes, and only the
// writer touches its output stream. A slow file cannot delay a swap. Copy
// complete text records, never window, tracker, plugin or proxy pointers.
#pragma once
#include <SDL.h>
#include <inttypes.h>
#include <stdarg.h>
#include <stdio.h>
#include <stdlib.h>

enum { FEEDBACK_LOG_CAPACITY = 1024, FEEDBACK_LOG_SLOTS = FEEDBACK_LOG_CAPACITY + 1 };
struct feedback_log {
    FILE *output;
    SDL_sem *free_slots, *pending;
    SDL_Thread *thread;
    unsigned next;
    uint64_t omitted;
    char line[FEEDBACK_LOG_SLOTS][320];
};

static int SDLCALL feedback_write(void *context)
{
    struct feedback_log *log = context;
    unsigned current = 0;
    int error = 0;
    while (SDL_SemWait(log->pending) == 0) {
        const char *line = log->line[current];
        if (!*line) return error;
        if (fputs(line, log->output) == EOF || fflush(log->output) == EOF) error = 1;
        current = (current + 1) % FEEDBACK_LOG_SLOTS;
        SDL_SemPost(log->free_slots);
    }
    return 1;
}

static struct feedback_log *feedback_log_open(FILE *output)
{
    struct feedback_log *log = calloc(1, sizeof(*log));
    if (!log) return NULL;
    log->output = output;
    log->pending = SDL_CreateSemaphore(0);
    log->free_slots = SDL_CreateSemaphore(FEEDBACK_LOG_CAPACITY);
    if (log->pending && log->free_slots)
        log->thread = SDL_CreateThread(feedback_write, "presentation-log", log);
    if (log->thread) return log;
    if (log->pending) SDL_DestroySemaphore(log->pending);
    if (log->free_slots) SDL_DestroySemaphore(log->free_slots);
    free(log);
    return NULL;
}

static void feedback_print(struct feedback_log *log, SDL_PRINTF_FORMAT_STRING const char *format, ...)
    SDL_PRINTF_VARARG_FUNC(2);
static void feedback_print(struct feedback_log *log, const char *format, ...)
{
    va_list args;
    va_start(args, format);
    if (!log) {
        // Occasional lifecycle messages when per-frame logging is off.
        vprintf(format, args);
        fflush(stdout);
    } else if (SDL_SemTryWait(log->free_slots) != 0) {
        ++log->omitted;
    } else {
        char *line = log->line[log->next];
        const size_t capacity = sizeof(log->line[0]);
        int n = vsnprintf(line, capacity, format, args);
        if (n <= 0 || (size_t)n >= capacity) {
            ++log->omitted;
            SDL_SemPost(log->free_slots);
        } else {
            log->next = (log->next + 1) % FEEDBACK_LOG_SLOTS;
            SDL_SemPost(log->pending);
        }
    }
    va_end(args);
}

// One slot is always reserved for shutdown. Drain accepted records before
// the tracker's final totals, even when all ordinary slots are occupied.
static void feedback_log_close(struct feedback_log *log)
{
    if (!log) return;
    log->line[log->next][0] = 0;
    SDL_SemPost(log->pending);
    int error = 0;
    SDL_WaitThread(log->thread, &error);
    if (log->omitted || error)
        fprintf(stderr, "[wayland] incomplete feedback log omitted=%" PRIu64 " output_error=%d\n",
                log->omitted, error);
    SDL_DestroySemaphore(log->free_slots);
    SDL_DestroySemaphore(log->pending);
    free(log);
}
