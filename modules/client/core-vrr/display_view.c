// The isolated Linux pacing process has no display connection. Support
// existing XCB property readers using exactly the same four public values
// as streaming_pacing_display_v1. No property name or request crosses IPC.
#include "../pacing_provider.h"
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <xcb/xcb.h>
#include <xcb/xcbext.h>

static const char *const names[] = {
    "GAMESCOPE_DISPLAY_REFRESH_RATE_FEEDBACK", "GAMESCOPE_VRR_FEEDBACK",
    "GAMESCOPE_LIMITER_FEEDBACK", "GAMESCOPE_ALLOW_TEARING"
};
enum { Root = 1, First = 128, Absent = 65535, Capacity = 32, Atom = 1, Property = 2 };
static _Atomic uint32_t state;

void streaming_update_display_view(const StreamingPacingDisplayV1 *display) {
    uint32_t bits = 0;
    if (display && display->size == sizeof(*display) && (display->flags & STREAMING_DISPLAY_GAMESCOPE)) {
        bits = display->flags & (STREAMING_DISPLAY_GAMESCOPE | STREAMING_DISPLAY_VRR_KNOWN |
            STREAMING_DISPLAY_VRR_ACTIVE | STREAMING_DISPLAY_LIMITED | STREAMING_DISPLAY_TEARING);
        if (display->refresh_hz >= 20 && display->refresh_hz <= 1000)
            bits |= display->refresh_hz << 16;
    }
    atomic_store(&state, bits);
}

// Replies are bounded and consumed once. A request snapshots a value,
// just as it would when an actual server processes GetProperty.
struct xcb_connection_t {
    _Atomic unsigned last;
    _Atomic uint64_t replies[Capacity];
};
static const xcb_setup_t setup = {.roots_len = 1};
static xcb_screen_t screen = {.root = Root};

xcb_connection_t *xcb_connect(const char *display, int *number) {
    if (display || !atomic_load(&state)) return NULL;
    if (number) *number = 0;
    return calloc(1, sizeof(xcb_connection_t));
}
void xcb_disconnect(xcb_connection_t *c) { free(c); }
int xcb_connection_has_error(xcb_connection_t *c) {
    return c && atomic_load(&state) ? 0 : XCB_CONN_ERROR;
}
int xcb_flush(xcb_connection_t *c) { return xcb_connection_has_error(c) ? 0 : 1; }
const xcb_setup_t *xcb_get_setup(xcb_connection_t *c) { return c ? &setup : NULL; }
xcb_screen_iterator_t xcb_setup_roots_iterator(const xcb_setup_t *s) {
    return s == &setup ? (xcb_screen_iterator_t){&screen, 1, 0} : (xcb_screen_iterator_t){0};
}

static unsigned request(xcb_connection_t *c, unsigned kind, unsigned value) {
    if (xcb_connection_has_error(c)) return 0;
    unsigned seq;
    do seq = atomic_fetch_add(&c->last, 1) + 1; while (!seq);
    atomic_store(&c->replies[seq % Capacity], ((uint64_t)seq << 32) | (kind << 16) | value);
    return seq;
}
static int consume(xcb_connection_t *c, unsigned seq, unsigned kind, unsigned *value) {
    if (!c || !seq) return 0;
    _Atomic uint64_t *slot = &c->replies[seq % Capacity];
    uint64_t token = atomic_load(slot);
    if (token >> 32 != seq || ((token >> 16) & 65535u) != kind ||
        !atomic_compare_exchange_strong(slot, &token, 0)) return 0;
    *value = (uint16_t)token;
    return 1;
}

xcb_intern_atom_cookie_t xcb_intern_atom(xcb_connection_t *c, uint8_t only_if_exists,
                                         uint16_t length, const char *name) {
    (void)only_if_exists;
    unsigned atom = XCB_ATOM_NONE;
    for (unsigned i = 0; i < sizeof(names)/sizeof(*names); ++i)
        if (name && length == strlen(names[i]) && !memcmp(name, names[i], length)) atom = First + i;
    return (xcb_intern_atom_cookie_t){request(c, Atom, atom)};
}
xcb_intern_atom_reply_t *xcb_intern_atom_reply(xcb_connection_t *c, xcb_intern_atom_cookie_t cookie,
                                               xcb_generic_error_t **error) {
    if (error) *error = NULL;
    unsigned atom;
    if (!consume(c, cookie.sequence, Atom, &atom)) return NULL;
    xcb_intern_atom_reply_t *r = calloc(1, sizeof(*r));
    if (r) { r->response_type = 1; r->sequence = cookie.sequence; r->atom = atom; }
    return r;
}

xcb_get_property_cookie_t xcb_get_property(xcb_connection_t *c, uint8_t remove, xcb_window_t window,
        xcb_atom_t property, xcb_atom_t type, uint32_t offset, uint32_t length) {
    unsigned value = Absent;
    const unsigned bits = atomic_load(&state);
    if (!remove && window == Root && !offset && length &&
        (type == XCB_ATOM_CARDINAL || type == XCB_ATOM_ANY)) {
        switch (property) {
            case First: if (bits >> 16) value = bits >> 16; break;
            case First+1:
                if (bits & STREAMING_DISPLAY_VRR_KNOWN) value = !!(bits & STREAMING_DISPLAY_VRR_ACTIVE);
                break;
            case First+2: value = !!(bits & STREAMING_DISPLAY_LIMITED); break;
            case First+3: value = !!(bits & STREAMING_DISPLAY_TEARING); break;
        }
    }
    return (xcb_get_property_cookie_t){request(c, Property, value)};
}
xcb_get_property_reply_t *xcb_get_property_reply(xcb_connection_t *c, xcb_get_property_cookie_t cookie,
                                                 xcb_generic_error_t **error) {
    if (error) *error = NULL;
    unsigned value;
    if (!consume(c, cookie.sequence, Property, &value) || xcb_connection_has_error(c)) return NULL;
    xcb_get_property_reply_t *r = calloc(1, sizeof(*r) + sizeof(uint32_t));
    if (!r) return NULL;
    r->response_type = 1;
    r->sequence = cookie.sequence;
    if (value != Absent) {
        r->type = XCB_ATOM_CARDINAL;
        r->format = 32;
        r->length = r->value_len = 1;
        memcpy(r + 1, &value, sizeof(uint32_t));
    }
    return r;
}
void *xcb_get_property_value(const xcb_get_property_reply_t *r) { return r ? (void *)(r + 1) : NULL; }
int xcb_get_property_value_length(const xcb_get_property_reply_t *r) {
    return r && r->format == 32 && r->value_len == 1 ? 4 : 0;
}
int xcb_poll_for_reply(xcb_connection_t *c, unsigned seq, void **reply, xcb_generic_error_t **error) {
    if (!reply) return 0;
    *reply = xcb_get_property_reply(c, (xcb_get_property_cookie_t){seq}, error);
    return *reply != NULL;
}
