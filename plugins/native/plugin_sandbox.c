#define _GNU_SOURCE
#include "plugin_guest.h"

int streaming_create_guest(void) { return streaming_guest_namespace(); }
