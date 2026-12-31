// Link only the SDK's private pacing view, never libxcb.
#include "../../../client/include/pacing_provider.h"
#include <assert.h>
#include <stdlib.h>
#include <string.h>
#include <xcb/xcb.h>
#include <xcb/xcbext.h>

void streaming_update_display_view(const StreamingPacingDisplayV1 *);

static xcb_atom_t atom(xcb_connection_t *c, const char *name) {
    xcb_intern_atom_cookie_t key = xcb_intern_atom(c, 0, strlen(name), name);
    xcb_intern_atom_reply_t *r = xcb_intern_atom_reply(c, key, NULL);
    assert(r && !xcb_intern_atom_reply(c, key, NULL));
    xcb_atom_t a = r->atom;
    free(r);
    return a;
}

static int read_value(xcb_connection_t *c, xcb_get_property_cookie_t cookie) {
    void *reply = NULL;
    assert(xcb_poll_for_reply(c, cookie.sequence, &reply, NULL) && reply);
    xcb_get_property_reply_t *r = reply;
    int v = -1;
    if (r->type == XCB_ATOM_CARDINAL) {
        assert(r->format == 32 && xcb_get_property_value_length(r) == 4);
        v = *(uint32_t *)xcb_get_property_value(r);
    } else {
        assert(r->type == XCB_ATOM_NONE && !xcb_get_property_value_length(r));
    }
    free(r);
    assert(!xcb_get_property_reply(c, cookie, NULL));
    return v;
}

int main(void) {
    StreamingPacingDisplayV1 state = {sizeof(state), STREAMING_DISPLAY_ADAPTIVE, 165, 120};
    streaming_update_display_view(&state);
    assert(!xcb_connect(NULL, NULL));
    state.flags |= STREAMING_DISPLAY_GAMESCOPE;
    streaming_update_display_view(&state);
    assert(!xcb_connect(":0", NULL));
    int number = -1;
    xcb_connection_t *c = xcb_connect(NULL, &number);
    assert(c && !number && !xcb_connection_has_error(c));
    xcb_screen_iterator_t screens = xcb_setup_roots_iterator(xcb_get_setup(c));
    assert(screens.rem == 1);
    xcb_window_t root = screens.data->root;
    assert(!atom(c, "GAMESCOPE_PID") && !atom(c, "GAMESCOPE_XWAYLAND_SERVER_ID"));
    assert(!atom(c, "_NET_ACTIVE_WINDOW") && !atom(c, "_NET_WM_NAME"));
    const xcb_atom_t hz = atom(c, "GAMESCOPE_DISPLAY_REFRESH_RATE_FEEDBACK");
    const xcb_atom_t vrr = atom(c, "GAMESCOPE_VRR_FEEDBACK");
    const xcb_atom_t limit = atom(c, "GAMESCOPE_LIMITER_FEEDBACK");
    const xcb_atom_t tear = atom(c, "GAMESCOPE_ALLOW_TEARING");
#define GET(a) xcb_get_property(c, 0, root, (a), XCB_ATOM_CARDINAL, 0, 1)
    assert(read_value(c, GET(vrr)) == -1);
    assert(read_value(c, GET(limit)) == 0 && read_value(c, GET(tear)) == 0);
    assert(read_value(c, xcb_get_property(c, 1, root, hz, XCB_ATOM_CARDINAL, 0, 1)) == -1);
    assert(read_value(c, xcb_get_property(c, 0, root + 1, hz, XCB_ATOM_CARDINAL, 0, 1)) == -1);
    assert(read_value(c, xcb_get_property(c, 0, root, hz, XCB_ATOM_STRING, 0, 1)) == -1);
    xcb_get_property_cookie_t previous = GET(hz);
    state.flags |= STREAMING_DISPLAY_VRR_KNOWN | STREAMING_DISPLAY_VRR_ACTIVE |
                   STREAMING_DISPLAY_TEARING | STREAMING_DISPLAY_LIMITED;
    state.refresh_hz = 144;
    streaming_update_display_view(&state);
    assert(read_value(c, previous) == 120 && read_value(c, GET(hz)) == 144);
    assert(read_value(c, GET(vrr)) == 1 && read_value(c, GET(limit)) == 1);
    assert(read_value(c, GET(tear)) == 1);
    state.flags &= ~STREAMING_DISPLAY_VRR_ACTIVE;
    state.refresh_hz = 1001;
    streaming_update_display_view(&state);
    assert(read_value(c, GET(vrr)) == 0 && read_value(c, GET(hz)) == -1);
    previous = GET(vrr);
    for (int i = 0; i < 40; ++i) (void)GET(tear);
    assert(!xcb_get_property_reply(c, previous, NULL));
    previous = GET(limit);
    streaming_update_display_view(NULL);
    assert(xcb_connection_has_error(c) && !xcb_get_property_reply(c, previous, NULL));
    xcb_disconnect(c);
    state.size--;
    streaming_update_display_view(&state);
    assert(!xcb_connect(NULL, NULL));
    return 0;
}
