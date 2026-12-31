#include "apple_port.h"
#include <bsm/libbsm.h>
#include <new>

namespace {
struct Bootstrap {
  mach_port_array_t saved = nullptr;
  mach_msg_type_number_t count = 0;
  mach_port_t listener = 0;
  ~Bootstrap() {
    apple_port::release(saved, count);
    if (listener)
      mach_port_mod_refs(mach_task_self(), listener, MACH_PORT_RIGHT_RECEIVE, -1);
  }
};
} // namespace
// Called with the SDK spawn lock held. Preserve every existing registered
// right. If the final slot is occupied, retain the ordinary byte transport.
extern "C" void *streaming_port_prepare() {
  auto b = new (std::nothrow) Bootstrap;
  auto task = mach_task_self();
  if (!b)
    return nullptr;
  if (mach_ports_lookup(task, &b->saved, &b->count) || b->count != 3 || b->saved[2] ||
      mach_port_allocate(task, MACH_PORT_RIGHT_RECEIVE, &b->listener) ||
      mach_port_insert_right(task, b->listener, b->listener, MACH_MSG_TYPE_MAKE_SEND)) {
    delete b;
    return nullptr;
  }
  mach_port_t set[3] = {b->saved[0], b->saved[1], b->listener};
  auto err = mach_ports_register(task, set, 3);
  apple_port::drop(b->listener);
  if (err) {
    delete b;
    return nullptr;
  }
  return b;
}
extern "C" bool streaming_port_restore(Bootstrap *b) {
  return !b || !mach_ports_register(mach_task_self(), b->saved, b->count);
}
extern "C" mach_port_t streaming_port_finish(Bootstrap *b, int pid) {
  if (!b)
    return 0;
  struct {
    mach_msg_header_t h;
    mach_msg_max_trailer_t trailer;
  } m{};
  auto options = MACH_RCV_MSG | MACH_RCV_TIMEOUT | MACH_RCV_TRAILER_TYPE(MACH_MSG_TRAILER_FORMAT_0) |
                 MACH_RCV_TRAILER_ELEMENTS(MACH_RCV_TRAILER_AUDIT);
  mach_port_t result = 0;
  // Do not trust a PID or port name supplied in a payload. The kernel
  // appends the audit trailer. The child has not been reaped.
  if (pid > 0 && !mach_msg(&m.h, options, 0, sizeof(m), b->listener, 250, 0)) {
    auto *t = reinterpret_cast<mach_msg_audit_trailer_t *>(&m.trailer);
    if (m.h.msgh_id == apple_port::hello && m.h.msgh_size == sizeof(m.h) &&
        !(m.h.msgh_bits & MACH_MSGH_BITS_COMPLEX) &&
        MACH_MSGH_BITS_REMOTE(m.h.msgh_bits) == MACH_MSG_TYPE_PORT_SEND &&
        t->msgh_trailer_size >= sizeof(*t) && audit_token_to_pid(t->msgh_audit) == pid) {
      result = m.h.msgh_remote_port;
      m.h.msgh_remote_port = 0;
    }
    mach_msg_destroy(&m.h);
  }
  delete b;
  return result;
}
extern "C" void streaming_port_close(mach_port_t p) { apple_port::drop(p); }
extern "C" bool streaming_port_send(mach_port_t peer, mach_port_t surface, uint32_t generation) {
  if (!peer || !surface || !generation)
    return false;
  apple_port::Offer m{};
  m.header.msgh_bits = MACH_MSGH_BITS_COMPLEX | MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, 0);
  m.header.msgh_remote_port = peer;
  m.header.msgh_id = apple_port::image;
  m.body.msgh_descriptor_count = 1;
  m.right.name = surface;
  m.right.disposition = MACH_MSG_TYPE_COPY_SEND;
  m.right.type = MACH_MSG_PORT_DESCRIPTOR;
  m.generation = generation;
  return !mach_msg(&m.header, MACH_SEND_MSG | MACH_SEND_TIMEOUT, sizeof(m), 0, 0, 0, 0);
}
