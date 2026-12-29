#pragma once
#include "apis_wire.h"
#include "platform.h"
#include "../../../modules/client/provider_bindings.h"

namespace external::apis {
inline bool bind(void *library, const std::string &contract, Reader &in) {
  auto get = reinterpret_cast<StreamingGetApiV1>(symbol(library, "streaming_get_api_v1"));
  auto bind_apis = reinterpret_cast<StreamingBindApisV1>(symbol(library, "streaming_bind_apis_v1"));
  const size_t length = in.left();
  return bind_image(contract.c_str(), in.take(length), length, get, bind_apis);
}
} // namespace external::apis
