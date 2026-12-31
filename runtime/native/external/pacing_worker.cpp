// The signed helper has one package, one clock, and no display connection.
// Exchange the existing pacing ABI inside the media sandbox's bounded frames.
#include "../../../modules/client/core-vrr/rpc.h"
#include <cstdio>
#include <cstring>
#include <memory>
#include <vector>

extern "C" void *streaming_vrr_external_session();
extern "C" void streaming_vrr_destroy(void *);
extern "C" int streaming_vrr_request(void *, const unsigned char *, size_t, void *, size_t);

int main() {
  using namespace VrrRpc;
  constexpr size_t limit = 4u << 20;
  static_assert(sizeof(Header) == 24);
  std::unique_ptr<void, decltype(&streaming_vrr_destroy)> policy(
      streaming_vrr_external_session(), streaming_vrr_destroy);
  if (!policy) return 1;
  std::vector<unsigned char> in, out;
  uint64_t previous = 0;
  for (;;) {
    uint32_t size;
    const size_t n = std::fread(&size, 1, sizeof(size), stdin);
    if (!n && std::feof(stdin)) return 0;
    uint64_t serial;
    if (n != sizeof(size) || size < sizeof(serial) + sizeof(Header) ||
        size > sizeof(serial) + sizeof(Header) + MaxPending + limit ||
        std::fread(&serial, sizeof(serial), 1, stdin) != 1 ||
        !serial || serial != previous + 1) return 1;
    previous = serial;
    size -= sizeof(serial);
    in.resize(size);
    if (std::fread(in.data(), 1, size, stdin) != size) return 1;
    Header h{};
    std::memcpy(&h, in.data(), sizeof(h));
    if (h.request > limit || h.response > limit || h.pending > MaxPending ||
        size != sizeof(h) + h.pending + h.request) return 1;
    size = sizeof(h) + h.response;
    out.resize(size);
    const uint32_t framed = size + sizeof(serial);
    if (!streaming_vrr_request(policy.get(), in.data(), in.size(), out.data(), out.size()) ||
        std::fwrite(&framed, sizeof(framed), 1, stdout) != 1 ||
        std::fwrite(&serial, sizeof(serial), 1, stdout) != 1 ||
        std::fwrite(out.data(), 1, size, stdout) != size || std::fflush(stdout)) return 1;
  }
}
