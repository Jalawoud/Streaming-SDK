#pragma once
// Match the scope in core-vrr/playout_rpc.h. Clang diagnoses a signed
// comparison inside the older inline FIFO implementation. Keep all
// fixture diagnostics enabled outside that include.
#if defined(__clang__)
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wsign-compare"
#endif
#include "../../../modules/client/predictive_fifo.h"
#if defined(__clang__)
#pragma clang diagnostic pop
#endif
