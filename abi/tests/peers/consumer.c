#define _POSIX_C_SOURCE 200809L
#include "streaming_resources.h"
#include "streaming_shared.h"
#include "fixture/slots.h"
#include <time.h>
#include <assert.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <fcntl.h>
#include <io.h>
#define flockfile _lock_file
#define funlockfile _unlock_file
#endif

static void wait_one_ms(void) {
#ifdef _WIN32
    Sleep(1);
#else
    nanosleep(&(struct timespec){0, 1000000}, NULL);
#endif
}

static atomic_int refs, sequence;
static void retain(void *ctx) { ++*(atomic_int *)ctx; }
static void release(void *ctx) { --*(atomic_int *)ctx; }
static streaming_bytes text(const char *s) {
    return (streaming_bytes){(const uint8_t *)s, strlen(s)};
}

enum { MAX_FRAME = 16 * 1024 * 1024 };
static streaming_bytes read_file(const char *name, int index, uint8_t **storage) {
    char path[64];
    int size = index < 0 ? snprintf(path, sizeof path, "%s", name)
                         : snprintf(path, sizeof path, "%s%d", name, index);
    assert(size >= 0 && (size_t)size < sizeof path);
    FILE *file = fopen(path, "rb");
    assert(file);
    /* Read sequentially. Large media requests and worker frames must not
       count against the callback thread's stack. */
    size_t capacity = 8192, n = 0;
    *storage = NULL;
    for (;;) {
        uint8_t *next = realloc(*storage, capacity);
        assert(next);
        *storage = next;
        n += fread(next + n, 1, capacity - n, file);
        assert(!ferror(file));
        if (feof(file)) break;
        if (capacity == MAX_FRAME) {
            assert(fgetc(file) == EOF && !ferror(file));
            break;
        }
        capacity *= 2;
    }
    fclose(file);
    return (streaming_bytes){*storage, n};
}

static void record(streaming_bytes method, streaming_bytes data) {
    flockfile(stdout);
    assert(fwrite(method.data, 1, method.len, stdout) == method.len);
    printf(" %zu\n", data.len);
    if (data.len) assert(fwrite(data.data, 1, data.len, stdout) == data.len);
    fflush(stdout);
    funlockfile(stdout);
}

/* {"controller":[...]} includes 32 decimal bytes at most. */
static char ticket[256] = "{\"cancellation\":true}";
static void output(void *ctx, streaming_bytes data) {
    record(text(ctx), data);
    if (!strcmp(ctx, "prepare_launch")) {
        assert(data.len && data.len < sizeof ticket);
        memcpy(ticket, data.data, data.len);
        ticket[data.len] = 0;
    }
}

struct pending {
    const char *method;
    int complete;
};

static void poll_output(void *ctx, streaming_bytes data) {
    struct pending *read = ctx;
    if (data.len) {
        record(text(read->method), data);
        read->complete = 1;
    }
}

static int32_t invoke(void *ctx, streaming_bytes method, streaming_bytes data,
                      streaming_write write, void *writer) {
    assert(ctx == &refs && refs == 1);
    record(method, data);
    uint8_t *storage;
    streaming_bytes reply = read_file("reply", sequence++, &storage);
    if (method.len == strlen("hooks.enter.wrap") &&
        !memcmp(method.data, "hooks.enter.wrap", method.len)) {
        assert(streaming_service_v1(text("hooks.next"), data, output, "hooks.next") == STREAMING_OK);
    } else if (method.len == strlen("portable.prepare") &&
               !memcmp(method.data, "portable.prepare", method.len)) {
        uint8_t *request;
        streaming_bytes query = read_file("portable-service", -1, &request);
        if (query.len) {
            assert(streaming_service_v1(text("portable.invoke"), query, output,
                                        "portable.invoke") == STREAMING_OK);
        }
        free(request);
    }
    write(writer, reply);
    free(storage);
    return STREAMING_OK;
}

int main(int argc, char **argv) {
    assert(argc > 2);
#ifdef _WIN32
    /* Interactive indices and framed callback bodies include both LF and ^Z. */
    assert(_setmode(_fileno(stdin), _O_BINARY) != -1);
    assert(_setmode(_fileno(stdout), _O_BINARY) != -1);
#endif
    uint8_t *storage;
    streaming_peer peer = {STREAMING_ABI_V1, sizeof peer, &refs, invoke, retain, release};
    streaming_endpoint *ep = NULL;
    assert(streaming_open_v1(text(argv[1]), read_file("config", -1, &storage),
                             getenv("STREAMING_TEST_NO_PEER") ? NULL : &peer,
                             &ep, output, "open") == STREAMING_OK);
    free(storage);
    atomic_int pins = 0;
    const PeerSlot *slot;
    for (size_t i = 0; (slot = peer_slot(i)); ++i) {
        streaming_resource resource = {STREAMING_ABI_V1, sizeof resource, text(slot->kind),
            slot->address, slot->length, &pins, retain, release};
        assert(streaming_bind_v1(ep, text(slot->name), &resource, output, "bind") == STREAMING_OK);
    }
    const char *control = getenv("STREAMING_TEST_CONTROL_METHOD");
    const char *interactive = getenv("STREAMING_TEST_INTERACTIVE");
    for (int i = 2; interactive || i < argc; ++i) {
        if (interactive) {
            record(text("@ready"), text(""));
            int index = getchar();
            if (index == EOF) break;
            assert(index < argc - 2);
            i = index + 2;
        }
        streaming_bytes input = read_file("request", i - 2, &storage);
        const char *wait = getenv("STREAMING_TEST_WAIT_METHOD");
        int32_t status;
        const size_t prefix = strlen("@share.");
        if (!strncmp(argv[i], "@share.", prefix)) {
            streaming_shared *shared = NULL;
            status = streaming_share_v1(ep, text(argv[i] + prefix), &shared, output, argv[i]);
            if (status == STREAMING_OK) {
                assert(shared);
                streaming_release_shared_v1(shared);
                record(text(argv[i]), text(""));
            } else {
                assert(!shared);
            }
        } else if (control && !strcmp(control, argv[i])) {
            streaming_endpoint *controller = NULL;
            assert(streaming_open_v1(text(argv[1]), text(ticket), NULL,
                                     &controller, output, "open") == STREAMING_OK);
            status = streaming_call_v1(controller, text(argv[i]), input, output, argv[i]);
            assert(streaming_close_v1(controller) == STREAMING_OK);
        } else if (wait && !strcmp(wait, argv[i])) {
            struct pending read = {argv[i], 0};
            while (1) {
                status = streaming_call_v1(ep, text(argv[i]), input, poll_output, &read);
                if (status != STREAMING_OK || read.complete) break;
                wait_one_ms();
            }
            if (!read.complete) record(text(argv[i]), text(""));
        } else {
            status = streaming_call_v1(ep, text(argv[i]), input, output, argv[i]);
        }
        free(storage);
        if (status != STREAMING_OK) {
            char code[16];
            snprintf(code, sizeof code, "%d", (int)status);
            record(text("!error"), text(code));
        }
    }
    assert(streaming_close_v1(ep) == STREAMING_OK);
    /* An asynchronous cleanup logger can still hold the peer after close. */
    for (int i = 0; i < 2000 && (refs || pins); ++i) {
        wait_one_ms();
    }
    assert(!refs && !pins);
    return 0;
}
