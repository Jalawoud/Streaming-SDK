#pragma once
#include "media_wire.h"

// A view has three borrowed pointers. Only length-delimited contents cross
// the boundary, including a custom descriptor and a partial logical record.
// The logical record size never determines a buffer allocation.
namespace external::data {
constexpr size_t descriptor_limit = 65536;
constexpr size_t chunk_limit = 4u << 20;
constexpr size_t wire_limit = chunk_limit + 2 * descriptor_limit + 128;

inline bool valid(const StreamingDataViewV1 &v) {
  if (v.size < sizeof(v) || !v.encoding || !*v.encoding ||
      v.descriptor_bytes > descriptor_limit || (v.descriptor_bytes && !v.descriptor) ||
      v.bytes > chunk_limit || (v.bytes && !v.data) ||
      v.offset > v.record_bytes || v.bytes > v.record_bytes - v.offset ||
      v.event > STREAMING_DATA_END || (v.event != STREAMING_DATA_CHUNK && v.record_bytes) ||
      (v.frame_bytes && v.record_bytes % v.frame_bytes)) return false;
  if (v.speaker_mask) {
    uint32_t speakers = 0;
    for (uint64_t m = v.speaker_mask; m; m &= m - 1) ++speakers;
    if (speakers != v.channels) return false;
  }
  return true;
}

inline bool encode_header(Bytes &out, const StreamingDataViewV1 &v) {
  if (!valid(v) || !put_string(out, v.encoding)) return false;
  append(out, v.channels);
  append(out, v.rate);
  append(out, v.speaker_mask);
  append(out, uint64_t(v.frame_bytes));
  append(out, v.record_bytes);
  append(out, v.offset);
  append(out, v.event);
  append(out, uint32_t(v.descriptor_bytes));
  append(out, uint32_t(v.bytes));
  append(out, v.descriptor, v.descriptor_bytes);
  return true;
}

inline bool encode(Bytes &out, const StreamingDataViewV1 &v) {
  if (!encode_header(out, v)) return false;
  append(out, v.data, v.bytes);
  return true;
}

// Keep the string and the source frame alive for the whole callback.
struct View {
  std::string encoding;
  StreamingDataViewV1 view{};

  bool decode(Reader &in) {
    auto &v = view;
    uint64_t stride;
    uint32_t descriptor, bytes;
    if (!get_string(in, encoding) || !in.read(v.channels) || !in.read(v.rate) ||
        !in.read(v.speaker_mask) || !in.read(stride) || stride > SIZE_MAX ||
        !in.read(v.record_bytes) || !in.read(v.offset) || !in.read(v.event) ||
        !in.read(descriptor) || !in.read(bytes) ||
        descriptor > descriptor_limit || bytes > chunk_limit || in.left() != descriptor + bytes)
      return false;
    v.size = sizeof(v);
    v.encoding = encoding.c_str();
    v.frame_bytes = size_t(stride);
    v.descriptor_bytes = descriptor;
    v.descriptor = descriptor ? in.take(descriptor) : nullptr;
    v.bytes = bytes;
    v.data = bytes ? in.take(bytes) : nullptr;
    return valid(v);
  }
};
} // namespace external::data
