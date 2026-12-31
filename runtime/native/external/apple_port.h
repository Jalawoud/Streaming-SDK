#pragma once
#include <mach/mach.h>
#include <IOSurface/IOSurface.h>
#include <cstdlib>

// Slot 2 carries only a send right to a one-shot rendezvous, never a
// surface. A worker has to answer from its own task before the first frame.
namespace apple_port {
constexpr mach_msg_id_t hello = 0x54534b31, image = 0x54534b32;
struct Offer {
  mach_msg_header_t header;
  mach_msg_body_t body;
  mach_msg_port_descriptor_t right;
  uint32_t generation;
};
inline void drop(mach_port_t p) {
  if (MACH_PORT_VALID(p))
    mach_port_deallocate(mach_task_self(), p);
}
inline void release(mach_port_array_t ports, mach_msg_type_number_t n) {
  if (!ports)
    return;
  for (unsigned i = 0; i < n; ++i)
    drop(ports[i]);
  vm_deallocate(mach_task_self(), reinterpret_cast<vm_address_t>(ports), n * sizeof(*ports));
}
#ifdef STREAMING_APPLE_SURFACE_WORKER
inline mach_port_t inbox = MACH_PORT_NULL;
inline bool connect() {
  mach_port_array_t ports = nullptr;
  mach_msg_type_number_t n = 0;
  if (mach_ports_lookup(mach_task_self(), &ports, &n))
    return false;
  bool ok = false;
  if (n == 3 && MACH_PORT_VALID(ports[2]) &&
      !mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &inbox)) {
    mach_msg_header_t m{};
    m.msgh_bits = MACH_MSGH_BITS(MACH_MSG_TYPE_COPY_SEND, MACH_MSG_TYPE_MAKE_SEND);
    m.msgh_remote_port = ports[2];
    m.msgh_local_port = inbox;
    m.msgh_id = hello;
    ok = mach_msg(&m, MACH_SEND_MSG | MACH_SEND_TIMEOUT, sizeof(m), 0, 0, 0, 0) == KERN_SUCCESS;
  }
  release(ports, n);
  if (!ok && inbox) {
    mach_port_mod_refs(mach_task_self(), inbox, MACH_PORT_RIGHT_RECEIVE, -1);
    inbox = 0;
  }
  return ok;
}
inline IOSurfaceRef receive(uint32_t generation) {
  struct {
    Offer offer;
    mach_msg_max_trailer_t trailer;
  } msg{};
  auto &m = msg.offer;
  if (!inbox || mach_msg(&m.header, MACH_RCV_MSG | MACH_RCV_TIMEOUT, 0, sizeof(msg), inbox, 25, 0))
    return nullptr;
  IOSurfaceRef result = nullptr;
  if (m.header.msgh_id == image && m.header.msgh_size == sizeof(Offer) &&
      (m.header.msgh_bits & MACH_MSGH_BITS_COMPLEX) && m.body.msgh_descriptor_count == 1 &&
      m.right.type == MACH_MSG_PORT_DESCRIPTOR && m.right.disposition == MACH_MSG_TYPE_PORT_SEND &&
      m.generation == generation)
    result = IOSurfaceLookupFromMachPort(m.right.name);
  mach_msg_destroy(&m.header);
  return result;
}
#endif
} // namespace apple_port
